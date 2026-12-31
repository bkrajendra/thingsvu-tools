// SPDX-License-Identifier: GPL-3.0-or-later
//! Reads a finished fab package again and compares it with the board: the layers by what each file
//! says it is (its X2 attributes, never its name), the outline, every hole by place and size, and
//! the parts of the BOM against those of the placement file.
//!
//! KiCad plots in millimetres from the page's corner with y turned round, so places in the files
//! compare directly with the board's.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use crate::fab::{EdgeShape, FabFacts, FootprintFacts, Hole};
use crate::geometry::{Nm, Point, Rect};
use crate::jlc::csv_columns;

/// One comparison: what was compared, whether it agrees, and with which numbers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageCheck {
    pub what: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// A file of the Gerber zip: its name and text.
pub type PackageFile = (String, String);

/// Places closer than this are the same (the files are rounded to 1 µm at worst).
const SAME: i64 = 5_000;

fn check(what: &'static str, problems: Vec<String>, good: String) -> PackageCheck {
    PackageCheck {
        what,
        ok: problems.is_empty(),
        detail: if problems.is_empty() { good } else { some(&problems) },
    }
}

/// The first few of a list, and how many more there are.
fn some(list: &[String]) -> String {
    const SHOWN: usize = 8;
    let mut text = list.iter().take(SHOWN).cloned().collect::<Vec<_>>().join("; ");
    if list.len() > SHOWN {
        text.push_str(&format!("; and {} more", list.len() - SHOWN));
    }
    text
}

fn mm(v: Nm) -> String {
    format!("{:.2}", v.to_mm())
}

fn at(p: Point) -> String {
    format!("({}, {}) mm", mm(p.x), mm(p.y))
}

fn same(a: Point, b: Point) -> bool {
    (a.x.0 - b.x.0).abs() <= SAME && (a.y.0 - b.y.0).abs() <= SAME
}

/// The value of an X2 file attribute, such as `Copper,L1,Top` for `FileFunction`: from a Gerber's
/// `%TF.…*%` or the comment form that older Gerbers and drill files use.
fn attribute<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("TF.{name},");
    text.lines().find_map(|line| {
        let value = &line[line.find(&key)? + key.len()..];
        Some(value.trim_end().trim_end_matches('%').trim_end_matches('*'))
    })
}

fn is_drill(text: &str) -> bool {
    text.trim_start().starts_with("M48")
}

/// Every copper layer once, both solder masks, one outline; no file cut short, none of another board.
fn layers(files: &[PackageFile], copper: usize) -> PackageCheck {
    let mut problems = Vec::new();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    let mut projects: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, text) in files {
        let end = if is_drill(text) { "M30" } else { "M02*" };
        if name.ends_with(".gbrjob") {
            continue;
        }
        if text.trim_end().lines().last().map(str::trim) != Some(end) {
            problems.push(format!("{name} is cut short: it does not end with {end}"));
        }
        if is_drill(text) {
            continue;
        }
        if let Some(id) = attribute(text, "ProjectId") {
            projects.entry(id).or_default().push(name);
        }
        let Some(function) = attribute(text, "FileFunction") else {
            continue;
        };
        let parts: Vec<&str> = function.split(',').collect();
        let layer = match (parts[0], parts.get(1)) {
            ("Copper", Some(n)) => format!("copper {n}"),
            ("Soldermask", Some(side)) => format!("solder mask {}", side.to_lowercase()),
            ("Profile", _) => "outline".to_owned(),
            _ => continue,
        };
        *found.entry(layer).or_default() += 1;
    }
    let wanted: Vec<String> = (1..=copper)
        .map(|n| format!("copper L{n}"))
        .chain(["solder mask top", "solder mask bot", "outline"].map(String::from))
        .collect();
    for layer in &wanted {
        match found.get(layer) {
            None => problems.push(format!("no file for {layer}")),
            Some(1) => {}
            Some(n) => problems.push(format!("{n} files for {layer}")),
        }
    }
    for layer in found.keys().filter(|l| !wanted.contains(l)) {
        problems.push(format!("a file for {layer}, which the board does not have"));
    }
    if projects.len() > 1 {
        let names = projects.values().min_by_key(|names| names.len()).cloned();
        problems.push(format!(
            "files of different boards: {} differ(s) from the rest",
            names.unwrap_or_default().join(", ")
        ));
    }
    check(
        "package layers",
        problems,
        format!("{copper} copper layers, both solder masks and one outline, each in a file that is whole"),
    )
}

/// What a Gerber draws: the ends of its lines and arcs, and the box around their centre lines.
#[derive(Default)]
struct Drawn {
    ends: Vec<Point>,
    extent: Vec<Point>,
}

/// Reads the draws of an outline file as KiCad writes it: absolute, mm or inch, G01 to G03.
fn drawn(text: &str) -> Option<Drawn> {
    let format = text.lines().find_map(|l| l.trim().strip_prefix("%FSLAX"))?;
    let decimals: u32 = format.chars().nth(1)?.to_digit(10)?;
    let unit = if text.contains("%MOIN*%") {
        25_400_000.0
    } else {
        1_000_000.0
    };
    let scale = unit / 10f64.powi(decimals as i32);
    let mut out = Drawn::default();
    let (mut now, mut arc) = (Point::new(Nm(0), Nm(0)), 0);
    for line in text.lines().map(str::trim) {
        let mut line = line.trim_end_matches('*');
        if line.starts_with('%') || line.starts_with("G04") {
            continue;
        }
        for (code, mode) in [("G01", 0), ("G02", 2), ("G03", 3)] {
            if let Some(rest) = line.strip_prefix(code) {
                (arc, line) = (mode, rest);
            }
        }
        let Some((words, operation)) = line.split_once('D') else {
            continue;
        };
        if words.is_empty() {
            continue;
        }
        let word = |letter: char| -> Option<i64> {
            let rest = &words[words.find(letter)? + 1..];
            let end = rest.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(rest.len());
            Some((rest[..end].parse::<f64>().ok()? * scale).round() as i64)
        };
        let to = Point::new(word('X').map_or(now.x, Nm), word('Y').map_or(now.y, |y| Nm(-y)));
        if operation.trim_start_matches('0') == "1" {
            out.ends.extend([now, to]);
            out.extent.extend([now, to]);
            if arc != 0 {
                let center = Point::new(now.x + Nm(word('I').unwrap_or(0)), now.y - Nm(word('J').unwrap_or(0)));
                out.extent.extend(turning_points(now, to, center, arc == 2));
            }
        }
        now = to;
    }
    Some(out)
}

/// The points of an arc that lie furthest left, right, up, and down, where the arc passes them.
/// Board coordinates have y down, so what the file calls clockwise is clockwise on the screen too.
fn turning_points(from: Point, to: Point, center: Point, clockwise: bool) -> Vec<Point> {
    use std::f64::consts::{FRAC_PI_2, TAU};
    // Counted against y down, a clockwise turn makes the angle grow.
    let angle = |p: Point| ((p.y.0 - center.y.0) as f64).atan2((p.x.0 - center.x.0) as f64);
    let radius = ((from.x.0 - center.x.0) as f64).hypot((from.y.0 - center.y.0) as f64);
    let (start, end) = if clockwise {
        (angle(from), angle(to))
    } else {
        (angle(to), angle(from))
    };
    let sweep = match (end - start).rem_euclid(TAU) {
        s if s < 1e-9 || from == to => TAU,
        s => s,
    };
    (0..4)
        .map(|quarter| f64::from(quarter) * FRAC_PI_2)
        .filter(|a| (a - start).rem_euclid(TAU) <= sweep)
        .map(|a| {
            Point::new(
                Nm(center.x.0 + (radius * a.cos()).round() as i64),
                Nm(center.y.0 + (radius * a.sin()).round() as i64),
            )
        })
        .collect()
}

/// The outline file draws this board's outline: every corner is there, and it is no larger.
fn outline(files: &[PackageFile], facts: &FabFacts) -> PackageCheck {
    const WHAT: &str = "package outline";
    let bad = |problem: String| check(WHAT, vec![problem], String::new());
    let is_outline = |text: &str| attribute(text, "FileFunction").is_some_and(|f| f.starts_with("Profile"));
    let Some((name, text)) = files.iter().find(|(_, t)| !is_drill(t) && is_outline(t)) else {
        return bad("no outline file to read".into());
    };
    let Some((drawn, extent)) = drawn(text).and_then(|d| {
        let extent = Rect::from_points(d.extent.iter().copied())?;
        Some((d, extent))
    }) else {
        return bad(format!("{name} draws nothing that can be read"));
    };
    let mut corners = Vec::new();
    let mut known = Vec::new();
    for edge in &facts.edges {
        match edge {
            EdgeShape::Open { start, end } => corners.extend([*start, *end]),
            EdgeShape::Closed { bounds } => known.extend([bounds.min, bounds.max]),
        }
    }
    let Some(board) = Rect::from_points(corners.iter().chain(&known).copied()) else {
        return bad("the board has no outline to compare with".into());
    };
    let size = |r: Rect| format!("{} x {} mm", mm(r.max.x - r.min.x), mm(r.max.y - r.min.y));
    let mut problems: Vec<String> = corners
        .iter()
        .filter(|c| !drawn.ends.iter().any(|e| same(*e, **c)))
        .map(|c| {
            format!(
                "the board's outline has a corner at {} and {name} has none there",
                at(*c)
            )
        })
        .collect();
    let reach = |d: i64| d > SAME;
    let smaller = reach(extent.min.x.0 - board.min.x.0)
        || reach(extent.min.y.0 - board.min.y.0)
        || reach(board.max.x.0 - extent.max.x.0)
        || reach(board.max.y.0 - extent.max.y.0);
    let larger = reach(board.min.x.0 - extent.min.x.0)
        || reach(board.min.y.0 - extent.min.y.0)
        || reach(extent.max.x.0 - board.max.x.0)
        || reach(extent.max.y.0 - board.max.y.0);
    // A curve may reach further than its ends, which is all that is known of the board's.
    if smaller || (larger && !facts.curved_edges) {
        problems.insert(
            0,
            format!(
                "{name} has an outline of {} from {}, the board {} from {}",
                size(extent),
                at(extent.min),
                size(board),
                at(board.min)
            ),
        );
    }
    check(WHAT, problems, format!("the outline is the board's, {}", size(extent)))
}

/// A hole of a drill file.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drilled {
    at: Point,
    diameter: Nm,
    /// Diameter along the slot, which is the diameter for a round hole.
    length: Nm,
    plated: bool,
}

/// Reads an Excellon file as KiCad writes it: metric or inch with a decimal point, slots as G85.
fn drilled(text: &str) -> Vec<Drilled> {
    let unit = if text.lines().any(|l| l.trim().starts_with("INCH")) {
        25_400_000.0
    } else {
        1_000_000.0
    };
    let plated = !attribute(text, "FileFunction").is_some_and(|f| f.starts_with("NonPlated"));
    let length = |t: &str| t.parse::<f64>().ok().map(|v| Nm((v * unit).round() as i64));
    let place = |t: &str| -> Option<Point> {
        let (x, y) = t.strip_prefix('X')?.split_once('Y')?;
        Some(Point::new(length(x)?, Nm(-length(y)?.0)))
    };
    let mut tools: HashMap<&str, Nm> = HashMap::new();
    let mut tool = Nm(0);
    let mut out = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.starts_with('T') {
            if let Some((name, size)) = line.split_once('C') {
                tools.extend(length(size).map(|d| (name, d)));
            } else {
                tool = tools.get(line).copied().unwrap_or(Nm(0));
            }
        } else if line.starts_with('X') {
            let (from, to) = line.split_once("G85").unwrap_or((line, line));
            if let (Some(a), Some(b)) = (place(from), place(to)) {
                let along = ((b.x.0 - a.x.0) as f64).hypot((b.y.0 - a.y.0) as f64).round() as i64;
                out.push(Drilled {
                    at: Point::new(Nm((a.x.0 + b.x.0) / 2), Nm((a.y.0 + b.y.0) / 2)),
                    diameter: tool,
                    length: Nm(tool.0 + along),
                    plated,
                });
            }
        }
    }
    out
}

fn hole_text(at_: Point, diameter: Nm, length: Nm, plated: bool) -> String {
    let size = if (length.0 - diameter.0).abs() <= SAME {
        format!("{} mm", mm(diameter))
    } else {
        format!("{} x {} mm", mm(diameter), mm(length))
    };
    format!("{} {size} at {}", if plated { "plated" } else { "non-plated" }, at(at_))
}

/// Every hole of the board is in the drill files, of its size, plated or not, and no other.
fn drill(files: &[PackageFile], facts: &FabFacts) -> PackageCheck {
    let mut left: HashMap<(i64, i64), Vec<Drilled>> = HashMap::new();
    let cell = |v: Nm| v.0.div_euclid(100_000);
    let mut count = 0;
    for hole in files.iter().filter(|(_, t)| is_drill(t)).flat_map(|(_, t)| drilled(t)) {
        left.entry((cell(hole.at.x), cell(hole.at.y))).or_default().push(hole);
        count += 1;
    }
    let wanted: Vec<&Hole> = facts
        .holes
        .iter()
        .filter(|h| h.drill.0 .0 > 0 && h.drill.1 .0 > 0)
        .collect();
    let mut problems = Vec::new();
    for h in &wanted {
        let (small, large) = (h.drill.0.min(h.drill.1), h.drill.0.max(h.drill.1));
        let (x, y) = (cell(h.at.x), cell(h.at.y));
        let found = (x - 1..=x + 1)
            .flat_map(|x| (y - 1..=y + 1).map(move |y| (x, y)))
            .any(|key| {
                let Some(holes) = left.get_mut(&key) else {
                    return false;
                };
                let near = |a: Nm, b: Nm| (a.0 - b.0).abs() <= SAME;
                let hit = holes.iter().position(|d| {
                    same(d.at, h.at) && near(d.diameter, small) && near(d.length, large) && d.plated == h.plated
                });
                hit.map(|i| holes.swap_remove(i)).is_some()
            });
        if !found {
            let owner = h.owner.as_deref().unwrap_or("a via");
            problems.push(format!(
                "missing: {} ({owner})",
                hole_text(h.at, small, large, h.plated)
            ));
        }
    }
    let mut extra: Vec<&Drilled> = left.values().flatten().collect();
    extra.sort_by_key(|d| (d.at.x, d.at.y));
    problems.extend(
        extra
            .iter()
            .map(|d| format!("not on the board: {}", hole_text(d.at, d.diameter, d.length, d.plated))),
    );
    if !problems.is_empty() {
        problems.insert(
            0,
            format!("{count} holes in the drill files, {} on the board", wanted.len()),
        );
    }
    check(
        "package holes",
        problems,
        format!("all {count} holes are the board's, by place, size and plating"),
    )
}

/// The references in the column of a BOM or placement file with one of `names`.
fn references(csv: &str, names: &[&str]) -> Option<BTreeSet<String>> {
    let mut lines = csv.lines().filter(|l| !l.trim().is_empty());
    let header = csv_columns(lines.next()?);
    let column = header.iter().position(|h| names.contains(&h.trim()))?;
    Some(
        lines
            .filter_map(|l| csv_columns(l).get(column).cloned())
            .flat_map(|refs| refs.split(',').map(|r| r.trim().to_owned()).collect::<Vec<_>>())
            .filter(|r| !r.is_empty())
            .collect(),
    )
}

/// What the schematic says about parts, for the comparison of the BOM with the placement file.
#[derive(Debug, Clone, Default)]
pub struct PartFlags {
    /// Not to be populated.
    pub dnp: BTreeSet<String>,
    /// Left off the board in the schematic, such as a cable or an enclosure.
    pub off_board: BTreeSet<String>,
}

/// Each part to place has a BOM line, and each part of the BOM is placed, apart from parts whose
/// own flags say otherwise; those are named.
fn parts(bom: &str, placement: &str, facts: &FabFacts, flags: &PartFlags) -> PackageCheck {
    const NAMES: [&str; 4] = ["Designator", "Refs", "Reference", "Ref"];
    let (Some(listed), Some(placed)) = (references(bom, &NAMES), references(placement, &NAMES)) else {
        return check(
            "package parts",
            vec!["the BOM or the placement file has no column of references".into()],
            String::new(),
        );
    };
    let by_ref: BTreeMap<&str, &FootprintFacts> = facts.footprints.iter().map(|f| (f.reference.as_str(), f)).collect();
    let on_board = |r: &String| by_ref.get(r.as_str()).copied();
    let mut problems = Vec::new();
    let mut by_hand = Vec::new();
    for r in listed.difference(&placed) {
        match on_board(r) {
            _ if flags.dnp.contains(r) || flags.off_board.contains(r) => {}
            Some(f) if f.dnp => {}
            Some(f) if f.exclude_from_pos => by_hand.push(r.clone()),
            Some(_) => problems.push(format!("{r} is in the BOM and not in the placement file")),
            None => problems.push(format!("{r} is in the BOM and not on the board")),
        }
    }
    let mut no_line = Vec::new();
    for r in placed.difference(&listed) {
        match on_board(r) {
            Some(f) if f.exclude_from_bom => no_line.push(r.clone()),
            _ => problems.push(format!("{r} is in the placement file and not in the BOM")),
        }
    }
    let mut good = format!(
        "{} parts are in both the BOM and the placement file",
        listed.intersection(&placed).count()
    );
    for (list, why) in [
        (&by_hand, "in the BOM but left out of placement by their own flag"),
        (&no_line, "placed but left out of the BOM by their own flag"),
    ] {
        if !list.is_empty() {
            good.push_str(&format!("; {why}: {}", some(list)));
        }
    }
    check("package parts", problems, good)
}

/// Compares the files of a finished package with the board. `gerbers` are the files of the Gerber
/// zip, `copper` is how many copper layers the board has.
pub fn check_package(
    gerbers: &[PackageFile],
    bom: &str,
    placement: &str,
    copper: usize,
    facts: &FabFacts,
    flags: &PartFlags,
) -> Vec<PackageCheck> {
    vec![
        layers(gerbers, copper),
        outline(gerbers, facts),
        drill(gerbers, facts),
        parts(bom, placement, facts, flags),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    fn gerber(function: &str, body: &str) -> String {
        format!(
            "%TF.GenerationSoftware,KiCad,Pcbnew,11.0.0-rc1*%\n%TF.ProjectId,a,0001,rev?*%\n%TF.FileFunction,{function}*%\n\
             %FSLAX46Y46*%\n%MOMM*%\nG01*\n%ADD10C,0.100000*%\nD10*\n{body}M02*\n"
        )
    }

    /// 20 x 10 mm from (10, 20), its right side a half circle that reaches 5 mm further.
    const OUTLINE: &str = "X10000000Y-20000000D02*\nX30000000Y-20000000D01*\nG75*\nG02*\n\
        X30000000Y-30000000I0J-5000000D01*\nG01*\nX30000000Y-30000000D02*\nX10000000Y-30000000D01*\n\
        X10000000Y-20000000D01*\n";

    const PTH: &str = "M48\n; #@! TF.FileFunction,Plated,1,2,PTH\nFMAT,2\nMETRIC\nT1C0.300\nT2C0.600\n%\nG90\nG05\n\
        T1\nX12.0Y-22.0\nT2\nX15.3Y-25.0G85X14.7Y-25.0\nG05\nM30\n";
    const NPTH: &str = "M48\n; #@! TF.FileFunction,NonPlated,1,2,NPTH\nMETRIC\nT1C3.200\n%\nT1\nX20.0Y-25.0\nM30\n";

    fn good() -> (Vec<PackageFile>, FabFacts) {
        let files = [
            ("a-F_Cu.gtl", gerber("Copper,L1,Top", "")),
            ("a-B_Cu.gbl", gerber("Copper,L2,Bot", "")),
            ("a-F_Mask.gts", gerber("Soldermask,Top", "")),
            ("a-B_Mask.gbs", gerber("Soldermask,Bot", "")),
            ("a-Edge_Cuts.gm1", gerber("Profile,NP", OUTLINE)),
            ("a-PTH.drl", PTH.to_owned()),
            ("a-NPTH.drl", NPTH.to_owned()),
            ("a-job.gbrjob", "{}".to_owned()),
        ];
        let line = |a, b| EdgeShape::Open { start: a, end: b };
        let hole = |at, a, b, plated| Hole {
            owner: None,
            at,
            drill: (Point::from_mm(a, 0.0).unwrap().x, Point::from_mm(b, 0.0).unwrap().x),
            plated,
            via: false,
        };
        let part = |r: &str| FootprintFacts {
            reference: r.into(),
            ..Default::default()
        };
        let facts = FabFacts {
            edges: vec![
                line(p(10.0, 20.0), p(30.0, 20.0)),
                line(p(30.0, 20.0), p(30.0, 30.0)),
                line(p(30.0, 30.0), p(10.0, 30.0)),
                line(p(10.0, 30.0), p(10.0, 20.0)),
            ],
            curved_edges: true,
            holes: vec![
                hole(p(12.0, 22.0), 0.3, 0.3, true),
                hole(p(15.0, 25.0), 1.2, 0.6, true),
                hole(p(20.0, 25.0), 3.2, 3.2, false),
            ],
            footprints: ["R1", "R2", "J1", "TP1"].map(part).to_vec(),
            ..Default::default()
        };
        (files.map(|(n, t)| (n.to_owned(), t)).to_vec(), facts)
    }

    const BOM: &str = "\"Comment\",\"Designator\"\n\"10k\",\"R1,R2\"\n\"USB\",\"J1\"\n";
    const CPL: &str = "Designator,Val\nR1,10k\nR2,10k\nJ1,USB\n";

    fn failed(
        files: &[PackageFile],
        bom: &str,
        cpl: &str,
        facts: &FabFacts,
        flags: &PartFlags,
    ) -> Vec<(&'static str, String)> {
        check_package(files, bom, cpl, 2, facts, flags)
            .into_iter()
            .filter(|c| !c.ok)
            .map(|c| (c.what, c.detail))
            .collect()
    }

    #[test]
    fn a_package_of_this_board_passes_and_says_what_it_compared() {
        let (files, facts) = good();
        let checks = check_package(&files, BOM, CPL, 2, &facts, &PartFlags::default());
        assert!(checks.iter().all(|c| c.ok), "{checks:?}");
        // The half circle reaches 5 mm past the corners.
        assert_eq!(checks[1].detail, "the outline is the board's, 25.00 x 10.00 mm");
        assert!(checks[2].detail.contains("all 3 holes"), "{checks:?}");
        assert!(checks[3].detail.starts_with("3 parts"), "{checks:?}");
    }

    #[test]
    fn a_missing_doubled_or_cut_layer_is_refused() {
        let (files, facts) = good();
        let flags = PartFlags::default();
        for (name, layer) in [("a-B_Cu.gbl", "copper L2"), ("a-F_Mask.gts", "solder mask top")] {
            let without: Vec<_> = files.iter().filter(|(n, _)| n != name).cloned().collect();
            let problems = failed(&without, BOM, CPL, &facts, &flags);
            assert_eq!(problems, [("package layers", format!("no file for {layer}"))]);
        }
        let mut doubled = files.clone();
        doubled[1].1 = doubled[0].1.clone();
        let problems = failed(&doubled, BOM, CPL, &facts, &flags);
        assert_eq!(problems[0].1, "2 files for copper L1; no file for copper L2");
        let mut cut = files.clone();
        cut[0].1 = cut[0].1.replace("M02*\n", "");
        assert!(failed(&cut, BOM, CPL, &facts, &flags)[0]
            .1
            .contains("a-F_Cu.gtl is cut short"));
        let mut foreign = files;
        foreign[0].1 = foreign[0].1.replace("ProjectId,a,0001", "ProjectId,b,0002");
        assert!(failed(&foreign, BOM, CPL, &facts, &flags)[0]
            .1
            .contains("different boards: a-F_Cu.gtl"));
    }

    #[test]
    fn another_boards_outline_is_refused() {
        let (mut files, mut facts) = good();
        files[4].1 = files[4].1.replace("X30000000", "X32000000");
        let problems = failed(&files, BOM, CPL, &facts, &PartFlags::default());
        assert_eq!(problems[0].0, "package outline");
        assert!(problems[0].1.contains("corner at (30.00, 20.00) mm"), "{problems:?}");
        // Without a curve on the board the file may not reach further than its corners.
        let (files, _) = good();
        facts.curved_edges = false;
        let problems = failed(&files, BOM, CPL, &facts, &PartFlags::default());
        assert!(problems[0].1.contains("an outline of 25.00 x 10.00 mm"), "{problems:?}");
    }

    #[test]
    fn a_wrong_drill_file_is_refused() {
        let flags = PartFlags::default();
        for (from, to, says) in [
            ("T1C0.300", "T1C0.400", "missing: plated 0.30 mm at (12.00, 22.00) mm"),
            ("X12.0Y-22.0\n", "", "2 holes in the drill files, 3 on the board"),
            (
                "X12.0Y",
                "X13.0Y",
                "not on the board: plated 0.30 mm at (13.00, 22.00) mm",
            ),
            ("G85X14.7", "G85X14.6", "missing: plated 0.60 x 1.20 mm"),
            ("Plated,1,2,PTH", "NonPlated,1,2,NPTH", "missing: plated 0.30 mm"),
        ] {
            let (mut files, facts) = good();
            files[5].1 = files[5].1.replace(from, to);
            let problems = failed(&files, BOM, CPL, &facts, &flags);
            assert_eq!(problems.len(), 1, "{from}: {problems:?}");
            assert!(problems[0].1.contains(says), "{from}: {problems:?}");
        }
    }

    #[test]
    fn bom_and_placement_name_the_same_parts() {
        let (files, mut facts) = good();
        let mut flags = PartFlags::default();
        let bom = format!("{BOM}\"Pad\",\"TP1\"\n\"Cable\",\"W1\"\n");
        let problems = failed(&files, &bom, CPL, &facts, &flags);
        assert_eq!(
            problems[0].1,
            "TP1 is in the BOM and not in the placement file; W1 is in the BOM and not on the board"
        );
        let more = format!("{CPL}TP1,Pad\n");
        assert_eq!(
            failed(&files, BOM, &more, &facts, &flags)[0].1,
            "TP1 is in the placement file and not in the BOM"
        );
        // Their own flags explain both.
        flags.off_board.insert("W1".into());
        facts.footprints[3].exclude_from_pos = true;
        let checks = check_package(&files, &bom, CPL, 2, &facts, &flags);
        assert!(
            checks[3].ok && checks[3].detail.contains("by their own flag: TP1"),
            "{checks:?}"
        );
        flags.dnp.insert("R2".into());
        assert!(failed(&files, &bom, "Ref,Val\nR1,10k\nJ1,USB\n", &facts, &flags).is_empty());
    }
}
