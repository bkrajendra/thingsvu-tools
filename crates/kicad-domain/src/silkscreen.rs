// SPDX-License-Identifier: GPL-3.0-or-later
//! Silkscreen (Phase 15.4): board text added on silkscreen, fabrication, or copper, and a tidy that
//! moves footprint references (and values) that are off the board, over pads, over another part,
//! or over other text. Text is judged by its ink as KiCad draws it (measured live, `measure_texts`
//! in the session), not by an estimate. Planning is pure; [`verify_text`] reads added and removed
//! text back, and moved text is read back as any `EditText`.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::board::Board;
use crate::board_detail::{BoardDetail, TextDetail};
use crate::board_edit::{measure, normalize_deg, BoardEditPlan, BoardOp};
use crate::footprint_edit::{TextValues, MIN_SILK_HEIGHT_NM, MIN_SILK_STROKE_NM};
use crate::geometry::{Nm, Point, Rect};
use crate::result::{ErrorCode, ToolError};

/// The layers board text can go on.
pub const BOARD_TEXT_LAYERS: [&str; 6] = ["F.SilkS", "B.SilkS", "F.Cu", "B.Cu", "F.Fab", "B.Fab"];
/// The space kept between moved text and pads, other text, and the board edge when none is given.
pub const DEFAULT_GAP_MM: f64 = 0.2;
/// Why a text stays that fits nowhere, with what can be done.
const NO_PLACE: &str = "no free place around the part; try turn: true and min_height_mm (0.8 is what most fabs print), or hide it with hide_unplaced: true";
const TOLERANCE_NM: i64 = 2_000;
const MAX_TEXT_LEN: usize = 120;

fn bad(message: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::InvalidArgument, message)
}

fn is_silk(layer: &str) -> bool {
    layer.ends_with(".SilkS")
}

fn front(layer: &str) -> bool {
    layer.starts_with("F.")
}

fn copper_of(layer: &str) -> &'static str {
    if front(layer) {
        "F.Cu"
    } else {
        "B.Cu"
    }
}

fn mm(n: Nm) -> String {
    format!("{:.2}", n.to_mm())
}

// ---------------------------------------------------------------- what is on the silkscreen

/// A visible text on a silkscreen layer, with its ink.
#[derive(Debug, Clone, PartialEq)]
pub struct SilkText {
    /// The text's own id.
    pub id: String,
    /// The footprint it belongs to (by reference), none for board text.
    pub owner: Option<String>,
    /// `Reference`, `Value`, another field's name, or `text`.
    pub field: String,
    pub text: String,
    pub layer: String,
    pub ink: Rect,
    pub detail: TextDetail,
}

impl SilkText {
    fn who(&self) -> String {
        match &self.owner {
            Some(o) if self.field == "Reference" => format!("{o} reference"),
            Some(o) if self.field == "Value" => format!("{o} value"),
            Some(o) => format!("{o} {} text", self.field),
            None => format!("text \"{}\"", self.text),
        }
    }
}

/// Every visible silkscreen text that KiCad measured.
pub fn silk_texts(detail: &BoardDetail, ink: &BTreeMap<String, Rect>) -> Vec<SilkText> {
    let mut out = Vec::new();
    let mut add = |owner: Option<&str>, t: &TextDetail| {
        if !t.visible || !is_silk(&t.layer) {
            return;
        }
        if let Some(r) = ink.get(&t.id) {
            out.push(SilkText {
                id: t.id.clone(),
                owner: owner.map(str::to_owned),
                field: t.name.clone(),
                text: t.text.clone(),
                layer: t.layer.clone(),
                ink: *r,
                detail: t.clone(),
            });
        }
    };
    for f in &detail.footprints {
        for t in &f.texts {
            add(Some(&f.reference), t);
        }
    }
    for t in &detail.texts {
        add(None, t);
    }
    out
}

/// What a silkscreen text runs into.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SilkFinding {
    pub text: String,
    pub id: String,
    pub owner: Option<String>,
    pub field: String,
    pub layer: String,
    /// Past the board outline (its box).
    pub off_board: bool,
    /// Pads whose copper it covers (`J1.1`).
    pub over_pads: Vec<String>,
    /// Other footprints whose courtyard it covers.
    pub over_parts: Vec<String>,
    /// Other silkscreen text it touches.
    pub over_text: Vec<String>,
}

impl SilkFinding {
    pub fn any(&self) -> bool {
        self.off_board || !self.over_pads.is_empty() || !self.over_parts.is_empty() || !self.over_text.is_empty()
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.off_board {
            parts.push("off the board".to_owned());
        }
        if !self.over_pads.is_empty() {
            parts.push(format!("over pads {}", self.over_pads.join(", ")));
        }
        if !self.over_parts.is_empty() {
            parts.push(format!("over {}", self.over_parts.join(", ")));
        }
        if !self.over_text.is_empty() {
            parts.push(format!("touching {}", self.over_text.join(", ")));
        }
        parts.join("; ")
    }
}

/// The pads (by `REF.number`) and their copper on one side's copper layer.
fn pads_on(board: &Board, copper: &str) -> Vec<(String, Rect)> {
    board
        .footprints
        .iter()
        .flat_map(|f| {
            f.pads
                .iter()
                .filter(|p| p.on_layer(copper))
                .filter_map(move |p| p.copper().map(|c| (format!("{}.{}", f.reference, p.number), c)))
        })
        .collect()
}

/// The courtyards of the footprints on one side.
fn parts_on(board: &Board, back: bool) -> Vec<(String, Rect)> {
    board
        .footprints
        .iter()
        .filter(|f| f.is_back() == back)
        .filter_map(|f| f.courtyard.map(|c| (f.reference.clone(), c)))
        .collect()
}

fn inside(outline: Rect, r: Rect) -> bool {
    r.min.x >= outline.min.x && r.min.y >= outline.min.y && r.max.x <= outline.max.x && r.max.y <= outline.max.y
}

/// What each visible silkscreen text runs into, with `ink` as measured (or as a plan would leave it).
pub fn findings(board: &Board, texts: &[SilkText]) -> Vec<SilkFinding> {
    let mut out = Vec::new();
    for t in texts {
        let copper = copper_of(&t.layer);
        let mut f = SilkFinding {
            text: t.text.clone(),
            id: t.id.clone(),
            owner: t.owner.clone(),
            field: t.field.clone(),
            layer: t.layer.clone(),
            off_board: board.outline.is_some_and(|o| !inside(o, t.ink)),
            ..SilkFinding::default()
        };
        for (name, c) in pads_on(board, copper) {
            if c.overlaps(t.ink) {
                f.over_pads.push(name);
            }
        }
        for (name, c) in parts_on(board, !front(&t.layer)) {
            if Some(&name) != t.owner.as_ref() && c.overlaps(t.ink) {
                f.over_parts.push(name);
            }
        }
        for o in texts {
            if o.id != t.id && o.layer == t.layer && o.ink.overlaps(t.ink) {
                f.over_text.push(o.who());
            }
        }
        out.push(f);
    }
    out
}

// ---------------------------------------------------------------- the tidy

#[derive(Debug, Clone, PartialEq)]
pub struct TidyOptions {
    /// Only these footprints' text (empty: every footprint).
    pub references: Vec<String>,
    /// Place every reference again, not only those with a problem.
    pub all: bool,
    /// Space kept to pads, other text, and the board edge.
    pub gap: Nm,
    /// Move text of locked footprints too.
    pub allow_locked: bool,
    /// Also move values that are on the silkscreen (references always are).
    pub values: bool,
    /// Try the text turned by a quarter too (Phase 26, P6).
    pub turn: bool,
    /// Where nothing fits, make the text smaller, down to this height.
    pub min_height: Option<Nm>,
    /// Hide the text that has a problem and fits nowhere.
    pub hide_unplaced: bool,
}

impl Default for TidyOptions {
    fn default() -> Self {
        TidyOptions {
            references: Vec::new(),
            all: false,
            gap: Nm((DEFAULT_GAP_MM * 1e6) as i64),
            allow_locked: false,
            values: true,
            turn: false,
            min_height: None,
            hide_unplaced: false,
        }
    }
}

/// A text the tidy moved, or could not place.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TidyMove {
    pub owner: String,
    pub field: String,
    /// Where its anchor goes (none when it could not be placed).
    pub to: Option<Point>,
    /// What was wrong, in words.
    pub was: String,
    /// `above`, `below`, `left`, `right`, a corner, or the reason it stays.
    pub place: String,
    /// Its height, when it was made smaller.
    pub height: Option<Nm>,
    /// It was turned by a quarter.
    pub turned: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TidyReport {
    pub findings_before: Vec<SilkFinding>,
    pub moved: Vec<TidyMove>,
    pub unplaced: Vec<TidyMove>,
    /// Text that fits nowhere and is hidden, as asked.
    pub hidden: Vec<TidyMove>,
    /// The findings with the moved text in its new places.
    pub findings_after: Vec<SilkFinding>,
}

/// A place for a text: its ink box, how it is reached from the text as it is, and how good it is
/// (smaller is better).
#[derive(Debug, Clone)]
struct Place {
    label: String,
    ink: Rect,
    /// The character height, stroke, and turn there.
    height: Nm,
    thickness: Nm,
    angle_deg: f64,
    cost: f64,
}

/// Steps along a part's side between the places tried.
const SLIDE_NM: i64 = 300_000;
const MAX_SLIDES: i64 = 40;

/// Places around a footprint's box for the centre of a text of size `w` x `h`: above, below, and
/// beside it, middle first and then along each side to past its corners, in rings outwards. The
/// second value is how far out the ring is.
fn candidates(around: Rect, w: Nm, h: Nm, gap: Nm, rings: i64) -> Vec<(String, i64, Point)> {
    let cx = (around.min.x.0 + around.max.x.0) / 2;
    let cy = (around.min.y.0 + around.max.y.0) / 2;
    let (half_w, half_h) = (w.0 / 2, h.0 / 2);
    // From the middle of a side to where the text is just past the corner.
    let slides = |half_side: i64, half_text: i64| {
        let end = half_side + gap.0 + half_text;
        let step = SLIDE_NM.max(end / MAX_SLIDES);
        let flush = (half_side - half_text).max(0);
        let mut at: Vec<i64> = (0..=end / step).map(|i| i * step).chain([flush, end]).collect();
        at.sort_unstable();
        at.dedup();
        at.into_iter()
            .flat_map(|d| if d == 0 { vec![0] } else { vec![-d, d] })
            .collect::<Vec<_>>()
    };
    let (across, down) = (
        slides(around.width().0 / 2, half_w),
        slides(around.height().0 / 2, half_h),
    );
    let mut out = Vec::new();
    for ring in 0..rings {
        let extra = ring * (w.0.min(h.0) + gap.0);
        let name = |side: &str, off: i64, half: i64, less: &str, more: &str| {
            let mut s = side.to_owned();
            if off != 0 {
                let word = if off < 0 { less } else { more };
                if off.abs() > half {
                    s = format!("{side} {word} corner");
                } else {
                    s = format!("{side}, {word}");
                }
            }
            if ring > 0 {
                s.push_str(" (further out)");
            }
            s
        };
        let above = around.min.y.0 - gap.0 - extra - half_h;
        let below = around.max.y.0 + gap.0 + extra + half_h;
        let left = around.min.x.0 - gap.0 - extra - half_w;
        let right = around.max.x.0 + gap.0 + extra + half_w;
        for &d in &across {
            for (side, y) in [("above", above), ("below", below)] {
                let label = name(side, d, around.width().0 / 2, "left", "right");
                out.push((label, extra, Point::new(Nm(cx + d), Nm(y))));
            }
        }
        for &d in &down {
            for (side, x) in [("left", left), ("right", right)] {
                let label = name(side, d, around.height().0 / 2, "up", "down");
                out.push((label, extra, Point::new(Nm(x), Nm(cy + d))));
            }
        }
    }
    out
}

/// Every place to try for a text around `around`, best first.
fn places(t: &SilkText, around: Rect, options: &TidyOptions) -> Vec<Place> {
    let (w, h) = (t.ink.width().0 as f64, t.ink.height().0 as f64);
    let now = centre(t.ink);
    let height = t.detail.height;
    // The size it has, then smaller ones down to the least asked for.
    let mut heights = vec![height];
    if let Some(least) = options.min_height.filter(|m| *m < height) {
        let middle = Nm((height.0 + least.0) / 2 / 10_000 * 10_000);
        if middle > least && middle < height {
            heights.push(middle);
        }
        heights.push(least);
    }
    let drawn = normalize_deg(t.detail.angle_deg) % 180.0;
    let mut turns = vec![false];
    if options.turn && (drawn < 0.5 || (drawn - 90.0).abs() < 0.5 || drawn > 179.5) {
        turns.push(true);
    }
    let mut out = Vec::new();
    for (smaller, to_height) in heights.iter().enumerate() {
        let scale = to_height.0 as f64 / height.0.max(1) as f64;
        let thickness = if smaller == 0 {
            t.detail.thickness
        } else {
            let scaled = (t.detail.thickness.0 as f64 * scale).round() as i64;
            Nm(scaled.max(MIN_SILK_STROKE_NM.min(t.detail.thickness.0)))
        };
        // A stroke kept thicker than its share makes the ink that much larger.
        let extra = (thickness.0 as f64 - t.detail.thickness.0 as f64 * scale).max(0.0);
        let (sw, sh) = (w * scale + extra, h * scale + extra);
        for &turned in &turns {
            let (pw, ph) = if turned { (sh, sw) } else { (sw, sh) };
            let (pw, ph) = (Nm(pw.round() as i64), Nm(ph.round() as i64));
            let angle_deg = match (turned, (drawn - 90.0).abs() < 0.5) {
                (false, _) => t.detail.angle_deg,
                (true, true) => 0.0,
                (true, false) => 90.0,
            };
            for (label, away, c) in candidates(around, pw, ph, options.gap, 3) {
                let min = Point::new(c.x - Nm(pw.0 / 2), c.y - Nm(ph.0 / 2));
                out.push(Place {
                    label: match (turned, smaller > 0) {
                        (true, _) => format!("{label}, turned"),
                        _ => label,
                    },
                    ink: Rect {
                        min,
                        max: Point::new(min.x + pw, min.y + ph),
                    },
                    height: *to_height,
                    thickness,
                    angle_deg,
                    // The size counts most, then staying close to the part, then the turn, then
                    // staying near where it is.
                    cost: distance(c, now)
                        + 2.0 * away as f64
                        + if turned { 1.0e6 } else { 0.0 }
                        + smaller as f64 * 50.0e6,
                });
            }
        }
    }
    out.sort_by(|a, b| a.cost.total_cmp(&b.cost));
    out
}

fn centre(r: Rect) -> Point {
    Point::new(Nm((r.min.x.0 + r.max.x.0) / 2), Nm((r.min.y.0 + r.max.y.0) / 2))
}

fn distance(a: Point, b: Point) -> f64 {
    ((a.x.0 - b.x.0) as f64).hypot((a.y.0 - b.y.0) as f64)
}

/// Plans moving footprint text off pads, other parts, other text, and the board edge. `detail` is
/// the board's full geometry and `ink` what KiCad measured (`BoardSession::measure_texts`); the
/// footprints' courtyards must be filled in `board`.
pub fn plan_tidy(
    board: &Board,
    detail: &BoardDetail,
    ink: &BTreeMap<String, Rect>,
    options: &TidyOptions,
) -> Result<(BoardEditPlan, TidyReport), ToolError> {
    if !(0..=5_000_000).contains(&options.gap.0) {
        return Err(bad("gap_mm is 0 to 5"));
    }
    if options
        .min_height
        .is_some_and(|h| !(300_000..=5_000_000).contains(&h.0))
    {
        return Err(bad("min_height_mm is 0.3 to 5"));
    }
    for r in &options.references {
        if !board.footprints.iter().any(|f| &f.reference == r) {
            return Err(ToolError::new(
                ErrorCode::SymbolNotFound,
                format!("no footprint {r} on the board (use pcb_list_footprints)"),
            ));
        }
    }
    let mut texts = silk_texts(detail, ink);
    if texts.is_empty() {
        return Err(bad("the board has no visible silkscreen text that KiCad could measure"));
    }
    let before = findings(board, &texts);
    let gap = options.gap;
    let outline = board.outline.map(|o| o.inflate(Nm(-gap.0)));
    let mut ops = Vec::new();
    let mut report = TidyReport {
        findings_before: before.iter().filter(|f| f.any()).cloned().collect(),
        ..TidyReport::default()
    };
    let wanted = |t: &SilkText| {
        let Some(owner) = &t.owner else { return false };
        let field_ok = t.field == "Reference" || (options.values && t.field == "Value");
        field_ok && (options.references.is_empty() || options.references.contains(owner))
    };
    let order: Vec<usize> = (0..texts.len())
        .filter(|&i| wanted(&texts[i]) && (options.all || before[i].any()))
        .collect();
    // The text that can move, each with the places that are clear of everything that does not.
    struct Job {
        index: usize,
        was: String,
        free: Vec<Place>,
    }
    let mut jobs: Vec<Job> = Vec::new();
    let as_it_is = |i: usize, was: &str, place: &str| TidyMove {
        owner: texts[i].owner.clone().unwrap_or_default(),
        field: texts[i].field.clone(),
        to: None,
        was: was.to_owned(),
        place: place.to_owned(),
        height: None,
        turned: false,
    };
    for &i in &order {
        let t = &texts[i];
        let owner = t.owner.as_deref().unwrap_or_default();
        let Some(f) = board.footprints.iter().find(|f| f.reference == owner) else {
            continue;
        };
        let was = if before[i].any() {
            before[i].describe()
        } else {
            "no problem (all: true)".to_owned()
        };
        let stays = if f.locked && !options.allow_locked {
            Some("its footprint is locked; pass allow_locked: true")
        } else if t.detail.locked {
            Some("the text is locked")
        } else if f.courtyard.or_else(|| f.extent()).is_none() {
            Some("the footprint has no courtyard or pads to place around")
        } else {
            None
        };
        if let Some(why) = stays {
            report.unplaced.push(as_it_is(i, &was, why));
            continue;
        }
        jobs.push(Job {
            index: i,
            was,
            free: Vec::new(),
        });
    }
    let moving: BTreeSet<usize> = jobs.iter().map(|j| j.index).collect();
    for job in &mut jobs {
        let t = &texts[job.index];
        let owner = t.owner.as_deref().unwrap_or_default();
        let Some(around) = board
            .footprints
            .iter()
            .find(|f| f.reference == owner)
            .and_then(|f| f.courtyard.or_else(|| f.extent()))
        else {
            continue;
        };
        let mut all = places(t, around, options);
        let Some(reach) = all.iter().map(|p| p.ink).reduce(|a, b| a.union(b)) else {
            continue;
        };
        let reach = reach.inflate(gap);
        let mut blocked: Vec<Rect> = pads_on(board, copper_of(&t.layer))
            .into_iter()
            .map(|(_, c)| c.inflate(gap))
            .chain(parts_on(board, !front(&t.layer)).into_iter().map(|(_, c)| c))
            .collect();
        blocked.extend(
            texts
                .iter()
                .enumerate()
                .filter(|(k, o)| !moving.contains(k) && o.layer == t.layer)
                .map(|(_, o)| o.ink.inflate(gap)),
        );
        blocked.retain(|b| b.overlaps(reach));
        // Past a neighbour, the text would read as the neighbour's.
        let neighbours: Vec<Rect> = parts_on(board, !front(&t.layer))
            .into_iter()
            .filter(|(name, c)| name != owner && c.overlaps(reach))
            .map(|(_, c)| c)
            .collect();
        let beyond = |ink: Rect| {
            let c = centre(ink);
            let near = Point::new(
                Nm(c.x.0.clamp(around.min.x.0, around.max.x.0)),
                Nm(c.y.0.clamp(around.min.y.0, around.max.y.0)),
            );
            (1..=16).any(|i| {
                let on = |a: Nm, b: Nm| Nm(a.0 + (b.0 - a.0) * i / 16);
                let q = Point::new(on(near.x, c.x), on(near.y, c.y));
                neighbours.iter().any(|n| n.contains(q))
            })
        };
        all.retain(|p| {
            outline.is_none_or(|o| inside(o, p.ink)) && !blocked.iter().any(|b| b.overlaps(p.ink)) && !beyond(p.ink)
        });
        job.free = all;
    }
    // The text with the fewest places goes first; one that is left without takes the place of
    // another that has somewhere else to go. A text that stays where it is stands in the way of the
    // others, so the round is run again with it there.
    jobs.sort_by_key(|j| (j.free.len(), j.index));
    let mut fixed: BTreeSet<usize> = BTreeSet::new();
    let chosen: BTreeMap<usize, Place> = loop {
        let mut chosen: BTreeMap<usize, Place> = BTreeMap::new();
        let clash =
            |a: usize, x: Rect, b: usize, y: Rect| texts[a].layer == texts[b].layer && x.inflate(gap).overlaps(y);
        let clear = |me: usize, p: &Place, chosen: &BTreeMap<usize, Place>, but: Option<usize>| {
            !fixed.iter().any(|&k| clash(me, p.ink, k, texts[k].ink))
                && !chosen
                    .iter()
                    .any(|(&k, o)| Some(k) != but && clash(me, p.ink, k, o.ink))
        };
        let mut stuck = None;
        for job in jobs.iter().filter(|j| !fixed.contains(&j.index)) {
            let me = job.index;
            if let Some(p) = job.free.iter().find(|p| clear(me, p, &chosen, None)) {
                chosen.insert(me, p.clone());
                continue;
            }
            let swap = job.free.iter().find_map(|p| {
                let mut in_the_way = chosen.iter().filter(|(&k, o)| clash(me, p.ink, k, o.ink));
                let (&other, _) = in_the_way.next()?;
                if in_the_way.next().is_some() || !clear(me, p, &chosen, Some(other)) {
                    return None;
                }
                let theirs = jobs.iter().find(|j| j.index == other)?;
                let to = theirs
                    .free
                    .iter()
                    .find(|q| !clash(other, q.ink, me, p.ink) && clear(other, q, &chosen, Some(other)))?;
                Some((p.clone(), other, to.clone()))
            });
            match swap {
                Some((mine, other, theirs)) => {
                    chosen.insert(other, theirs);
                    chosen.insert(me, mine);
                }
                None if options.hide_unplaced && before[me].any() => {}
                None => {
                    stuck = Some(me);
                    break;
                }
            }
        }
        match stuck {
            Some(i) => {
                fixed.insert(i);
            }
            None => break chosen,
        }
    };
    jobs.sort_by_key(|j| order.iter().position(|&i| i == j.index));
    for job in &jobs {
        let i = job.index;
        let t = texts[i].clone();
        let owner = t.owner.clone().unwrap_or_default();
        let Some(f) = board.footprints.iter().find(|f| f.reference == owner) else {
            continue;
        };
        let from = TextValues::of(&t.detail);
        let to = match chosen.get(&i) {
            Some(p) => {
                let scale = p.height.0 as f64 / t.detail.height.0.max(1) as f64;
                let offset = t.detail.at - centre(t.ink);
                let (x, y) = (offset.x.0 as f64 * scale, offset.y.0 as f64 * scale);
                let turned = p.angle_deg != t.detail.angle_deg;
                // A quarter turn counter-clockwise on screen (y grows down), or back.
                let (x, y) = match (turned, p.angle_deg == 0.0) {
                    (false, _) => (x, y),
                    (true, false) => (y, -x),
                    (true, true) => (-y, x),
                };
                let anchor = centre(p.ink) + Point::new(Nm(x.round() as i64), Nm(y.round() as i64));
                let to = TextValues {
                    at: anchor,
                    height: p.height,
                    thickness: p.thickness,
                    angle_deg: normalize_deg(p.angle_deg),
                    ..from.clone()
                };
                texts[i].ink = p.ink;
                texts[i].detail.at = anchor;
                texts[i].detail.height = p.height;
                texts[i].detail.angle_deg = p.angle_deg;
                report.moved.push(TidyMove {
                    owner: owner.clone(),
                    field: t.field.clone(),
                    to: Some(anchor),
                    was: job.was.clone(),
                    place: p.label.clone(),
                    height: (p.height != t.detail.height).then_some(p.height),
                    turned,
                });
                to
            }
            None => {
                let stay = |place: &str| TidyMove {
                    owner: owner.clone(),
                    field: t.field.clone(),
                    to: None,
                    was: job.was.clone(),
                    place: place.to_owned(),
                    height: None,
                    turned: false,
                };
                if !before[i].any() {
                    // all: true, and it is fine where it is.
                    continue;
                }
                if !options.hide_unplaced {
                    report.unplaced.push(stay(NO_PLACE));
                    continue;
                }
                texts[i].detail.visible = false;
                report.hidden.push(stay("hidden: no free place around the part"));
                TextValues {
                    visible: false,
                    ..from.clone()
                }
            }
        };
        ops.push(BoardOp::EditText {
            reference: owner,
            id: f.id.clone(),
            field: if t.field == "Reference" { "Reference" } else { "Value" },
            from,
            to,
        });
    }
    texts.retain(|t| t.detail.visible);
    report.findings_after = findings(board, &texts).into_iter().filter(|f| f.any()).collect();
    if ops.is_empty() {
        let message = if report.findings_before.is_empty() {
            "no silkscreen text is off the board, over pads, over another part, or over other text; nothing to tidy"
                .to_owned()
        } else if report.unplaced.is_empty() {
            "the text with problems is not footprint reference or value text, or not among the references named"
                .to_owned()
        } else {
            format!(
                "nothing can be moved: {}",
                report
                    .unplaced
                    .iter()
                    .map(|u| format!("{} {} ({})", u.owner, u.field.to_lowercase(), u.place))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        };
        return Err(bad(message));
    }
    let mut warnings = Vec::new();
    for u in &report.unplaced {
        warnings.push(format!(
            "{} {} stays where it is: {}",
            u.owner,
            u.field.to_lowercase(),
            u.place
        ));
    }
    let measured = measure(board);
    Ok((
        BoardEditPlan {
            kind: "silk_tidy",
            operations: ops,
            before: measured.clone(),
            after: measured,
            warnings,
            expected: board.clone(),
        },
        report,
    ))
}

// ---------------------------------------------------------------- board text

/// A piece of board text to add, centred on `at`.
#[derive(Debug, Clone, PartialEq)]
pub struct TextRequest {
    pub text: String,
    pub layer: String,
    pub at: Point,
    pub height: Nm,
    pub thickness: Nm,
    pub angle_deg: f64,
    /// Copper only: the text is cut out of a filled box.
    pub knockout: bool,
}

/// Checks a request before it is measured; returns whether it is mirrored (on the back).
pub fn check_text_request(r: &TextRequest) -> Result<bool, ToolError> {
    let text = r.text.trim();
    if text.is_empty() {
        return Err(bad("a text is empty"));
    }
    if r.text.chars().count() > MAX_TEXT_LEN {
        return Err(bad(format!("a text is longer than {MAX_TEXT_LEN} characters")));
    }
    if r.text.chars().any(|c| c.is_control()) {
        return Err(bad(format!(
            "\"{}\": one line of text, without tabs or line breaks",
            r.text.escape_default()
        )));
    }
    if !BOARD_TEXT_LAYERS.contains(&r.layer.as_str()) {
        return Err(bad(format!(
            "\"{text}\": layer is one of {}",
            BOARD_TEXT_LAYERS.join(", ")
        )));
    }
    if !(300_000..=25_000_000).contains(&r.height.0) {
        return Err(bad(format!("\"{text}\": height_mm is 0.3 to 25")));
    }
    if !(30_000..=5_000_000).contains(&r.thickness.0) {
        return Err(bad(format!("\"{text}\": thickness_mm is 0.03 to 5")));
    }
    if r.knockout && !r.layer.ends_with(".Cu") {
        return Err(bad(format!("\"{text}\": knockout is for copper text (F.Cu or B.Cu)")));
    }
    Ok(!front(&r.layer))
}

/// Plans adding board text (each with its ink as KiCad measured it) and removing board text by id.
pub fn plan_board_text(
    board: &Board,
    detail: &BoardDetail,
    existing_ink: &BTreeMap<String, Rect>,
    add: &[(TextRequest, Option<Rect>)],
    remove: &[String],
) -> Result<BoardEditPlan, ToolError> {
    if add.is_empty() && remove.is_empty() {
        return Err(bad("nothing to do; give texts to add or ids to remove"));
    }
    let mut ops = Vec::new();
    let mut warnings = Vec::new();
    let mut seen = BTreeSet::new();
    for id in remove {
        if !seen.insert(id.as_str()) {
            return Err(bad(format!("{id} is named twice")));
        }
        let Some(t) = detail.texts.iter().find(|t| &t.id == id) else {
            let footprint = detail.footprints.iter().find(|f| f.texts.iter().any(|t| &t.id == id));
            return Err(match footprint {
                Some(f) => bad(format!(
                    "{id} is text of {}; footprint text is hidden or moved with pcb_footprint_edit_plan, not removed",
                    f.reference
                )),
                None => ToolError::new(
                    ErrorCode::SymbolNotFound,
                    format!("no board text {id} (pcb_list_drawings with kinds: [\"text\"] lists them)"),
                ),
            });
        };
        if t.locked {
            return Err(bad(format!(
                "the text \"{}\" ({id}) is locked; unlock it in KiCad first",
                t.text
            )));
        }
        ops.push(BoardOp::RemoveText {
            id: id.clone(),
            text: t.text.clone(),
            layer: t.layer.clone(),
        });
    }
    // The silkscreen as it will be, to check new text against.
    let mut silk: Vec<SilkText> = silk_texts(detail, existing_ink)
        .into_iter()
        .filter(|t| !remove.contains(&t.id))
        .collect();
    for (i, (r, ink)) in add.iter().enumerate() {
        let mirrored = check_text_request(r)?;
        let label = format!("\"{}\"", r.text.trim());
        let Some(ink) = *ink else {
            return Err(ToolError::new(
                ErrorCode::KicadError,
                format!("KiCad could not measure {label}"),
            ));
        };
        if let Some(o) = board.outline {
            if !inside(o, ink) {
                warnings.push(format!(
                    "{label} on {} reaches past the board edge (its ink is {} x {} mm); the board house cuts it off",
                    r.layer,
                    mm(ink.width()),
                    mm(ink.height())
                ));
            }
        } else {
            warnings.push(format!("{label}: the board has no outline to check it against"));
        }
        if is_silk(&r.layer) {
            if r.height.0 < MIN_SILK_HEIGHT_NM || r.thickness.0 < MIN_SILK_STROKE_NM {
                warnings.push(format!(
                    "{label} is {} mm tall with a {} mm stroke; most fabs print {:.1} mm and {:.2} mm or more",
                    mm(r.height),
                    mm(r.thickness),
                    MIN_SILK_HEIGHT_NM as f64 / 1e6,
                    MIN_SILK_STROKE_NM as f64 / 1e6
                ));
            }
            let pads: Vec<String> = pads_on(board, copper_of(&r.layer))
                .into_iter()
                .filter(|(_, c)| c.overlaps(ink))
                .map(|(n, _)| n)
                .collect();
            if !pads.is_empty() {
                warnings.push(format!(
                    "{label} covers pads {}; silkscreen is not printed on pads (DRC: silk_over_copper)",
                    pads.join(", ")
                ));
            }
            let over: Vec<String> = silk
                .iter()
                .filter(|o| o.layer == r.layer && o.ink.overlaps(ink))
                .map(SilkText::who)
                .collect();
            if !over.is_empty() {
                warnings.push(format!("{label} touches {}", over.join(", ")));
            }
            silk.push(SilkText {
                id: format!("new-{i}"),
                owner: None,
                field: "text".into(),
                text: r.text.clone(),
                layer: r.layer.clone(),
                ink,
                detail: TextDetail {
                    id: String::new(),
                    name: "text".into(),
                    text: r.text.clone(),
                    layer: r.layer.clone(),
                    at: r.at,
                    angle_deg: r.angle_deg,
                    height: r.height,
                    thickness: r.thickness,
                    visible: true,
                    locked: false,
                },
            });
        }
        if r.layer.ends_with(".Cu") {
            // Copper text has no net: touching any copper on its layer is a short.
            let area = if r.knockout {
                ink.inflate(Nm(r.height.0 / 5))
            } else {
                ink
            };
            let mut hits: Vec<String> = pads_on(board, &r.layer)
                .into_iter()
                .filter(|(_, c)| c.overlaps(area))
                .map(|(n, _)| format!("pad {n}"))
                .collect();
            for t in board.tracks.iter().filter(|t| t.layer == r.layer) {
                if let Some(b) = Rect::from_points([t.start, t.end]) {
                    if b.inflate(Nm(t.width.0 / 2)).overlaps(area) {
                        hits.push(format!("a {} track", t.net));
                    }
                }
            }
            for v in &board.vias {
                let b = Rect {
                    min: Point::new(v.at.x - Nm(v.diameter.0 / 2), v.at.y - Nm(v.diameter.0 / 2)),
                    max: Point::new(v.at.x + Nm(v.diameter.0 / 2), v.at.y + Nm(v.diameter.0 / 2)),
                };
                if b.overlaps(area) {
                    hits.push(format!("a {} via", v.net));
                }
            }
            hits.dedup();
            if !hits.is_empty() {
                return Err(bad(format!(
                    "{label} on {} would touch {}: copper text has no net, so that is a short; move it",
                    r.layer,
                    hits.join(", ")
                )));
            }
            if board.zones.iter().any(|z| z.layers.contains(&r.layer)) {
                warnings.push(format!(
                    "{label}: the pours on {} are filled around it (the zones are refilled after applying)",
                    r.layer
                ));
            }
        }
        ops.push(BoardOp::AddText {
            text: r.text.trim().to_owned(),
            layer: r.layer.clone(),
            at: r.at,
            height: r.height,
            thickness: r.thickness,
            angle_deg: normalize_deg(r.angle_deg),
            mirrored,
            knockout: r.knockout,
            ink,
        });
    }
    let measured = measure(board);
    Ok(BoardEditPlan {
        kind: "silk_text",
        operations: ops,
        before: measured.clone(),
        after: measured,
        warnings,
        expected: board.clone(),
    })
}

/// Reads added and removed board text back.
pub fn verify_text(operations: &[BoardOp], detail: &BoardDetail) -> Vec<String> {
    let near = |a: Point, b: Point| (a.x.0 - b.x.0).abs() <= TOLERANCE_NM && (a.y.0 - b.y.0).abs() <= TOLERANCE_NM;
    let mut problems = Vec::new();
    for op in operations {
        match op {
            BoardOp::AddText {
                text,
                layer,
                at,
                height,
                ..
            } => {
                let found = detail.texts.iter().any(|t| {
                    &t.text == text
                        && &t.layer == layer
                        && near(t.at, *at)
                        && (t.height.0 - height.0).abs() <= TOLERANCE_NM
                });
                if !found {
                    problems.push(format!(
                        "no text \"{text}\" on {layer} at ({:.3}, {:.3}) mm after applying",
                        at.x.to_mm(),
                        at.y.to_mm()
                    ));
                }
            }
            BoardOp::RemoveText { id, text, .. } if detail.texts.iter().any(|t| &t.id == id) => {
                problems.push(format!("the text \"{text}\" ({id}) is still there"));
            }
            _ => {}
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::{BoardFootprint, BoardPad};
    use crate::board_detail::FootprintDetail;

    fn n(mm: f64) -> Nm {
        Nm((mm * 1e6).round() as i64)
    }

    fn p(x: f64, y: f64) -> Point {
        Point::new(n(x), n(y))
    }

    fn r(x0: f64, y0: f64, x1: f64, y1: f64) -> Rect {
        Rect::from_points([p(x0, y0), p(x1, y1)]).unwrap()
    }

    /// A two-pad part at (x, y): pads 1.6 mm apart, courtyard 3 x 1.5 mm.
    fn part(reference: &str, x: f64, y: f64) -> BoardFootprint {
        let pad = |number: &str, dx: f64| BoardPad {
            number: number.into(),
            kind: "smd".into(),
            at: p(x + dx, y),
            net: format!("N{number}"),
            size: Some((n(0.8), n(0.95))),
            angle_deg: 0.0,
            layers: vec!["F.Cu".into()],
            ..Default::default()
        };
        BoardFootprint {
            id: format!("id-{reference}"),
            reference: reference.into(),
            value: "1k".into(),
            lib_id: "L:R".into(),
            layer: "F.Cu".into(),
            position: p(x, y),
            rotation_deg: 0.0,
            locked: false,
            dnp: false,
            exclude_from_bom: false,
            exclude_from_pos: false,
            board_only: false,
            pads: vec![pad("1", -0.8), pad("2", 0.8)],
            courtyard: Some(r(x - 1.5, y - 0.75, x + 1.5, y + 0.75)),
            courtyard_local: None,
        }
    }

    fn text(id: &str, name: &str, s: &str, at: Point) -> TextDetail {
        TextDetail {
            id: id.into(),
            name: name.into(),
            text: s.into(),
            layer: "F.SilkS".into(),
            at,
            angle_deg: 0.0,
            height: n(1.0),
            thickness: n(0.15),
            visible: true,
            locked: false,
        }
    }

    /// Ink of a 1 mm two-letter reference centred on `at`: 1.7 x 1.15 mm.
    fn ink_at(at: Point) -> Rect {
        Rect {
            min: Point::new(at.x - n(0.85), at.y - n(0.575)),
            max: Point::new(at.x + n(0.85), at.y + n(0.575)),
        }
    }

    struct Setup {
        board: Board,
        detail: BoardDetail,
        ink: BTreeMap<String, Rect>,
    }

    fn setup(parts: Vec<(BoardFootprint, Point)>) -> Setup {
        let mut detail = BoardDetail::default();
        let mut ink = BTreeMap::new();
        let mut board = Board {
            outline: Some(r(0.0, 0.0, 30.0, 20.0)),
            copper_layers: vec!["F.Cu".into(), "B.Cu".into()],
            ..Board::default()
        };
        for (f, at) in parts {
            let id = format!("t-{}", f.reference);
            ink.insert(id.clone(), ink_at(at));
            detail.footprints.push(FootprintDetail {
                reference: f.reference.clone(),
                texts: vec![text(&id, "Reference", &f.reference, at)],
                ..FootprintDetail::default()
            });
            board.footprints.push(f);
        }
        Setup { board, detail, ink }
    }

    #[test]
    fn findings_name_what_text_runs_into() {
        // R1's reference sits on its own pads; R2's reaches past the top edge; R3's is fine.
        let s = setup(vec![
            (part("R1", 10.0, 10.0), p(10.0, 10.0)),
            (part("R2", 20.0, 1.5), p(20.0, 0.2)),
            (part("R3", 5.0, 15.0), p(5.0, 13.6)),
        ]);
        let texts = silk_texts(&s.detail, &s.ink);
        let f = findings(&s.board, &texts);
        let by = |r: &str| f.iter().find(|x| x.owner.as_deref() == Some(r)).unwrap();
        assert_eq!(by("R1").over_pads, vec!["R1.1", "R1.2"]);
        assert!(by("R2").off_board);
        assert!(!by("R3").any(), "{:?}", by("R3"));
    }

    #[test]
    fn the_tidy_moves_only_what_has_a_problem_to_the_nearest_free_place() {
        let s = setup(vec![
            (part("R1", 10.0, 10.0), p(10.0, 10.0)),
            (part("R3", 5.0, 15.0), p(5.0, 13.6)),
        ]);
        let (plan, report) = plan_tidy(&s.board, &s.detail, &s.ink, &TidyOptions::default()).unwrap();
        assert_eq!(plan.kind, "silk_tidy");
        assert_eq!(plan.operations.len(), 1);
        assert_eq!(report.moved[0].owner, "R1");
        assert!(report.findings_after.is_empty(), "{:?}", report.findings_after);
        let BoardOp::EditText { to, from, field, .. } = &plan.operations[0] else {
            panic!()
        };
        assert_eq!(*field, "Reference");
        // Above or below the courtyard, clear of it by the gap.
        assert_eq!(to.at.x, from.at.x);
        let half = n(0.575);
        assert!(
            to.at.y + half <= n(9.25 - 0.2) + Nm(1) || to.at.y - half >= n(10.75 + 0.2) - Nm(1),
            "{:?}",
            to.at
        );
        assert_eq!(to.layer, from.layer);
        assert_eq!(to.height, from.height);
    }

    #[test]
    fn moved_text_avoids_neighbours_and_other_text() {
        // R2 sits right above R1, and R1's reference is on R1's pads: above is taken by R2's
        // courtyard, so it goes below.
        let s = setup(vec![
            (part("R1", 10.0, 10.0), p(10.0, 10.0)),
            (part("R2", 10.0, 7.6), p(13.5, 7.6)),
        ]);
        let (plan, report) = plan_tidy(&s.board, &s.detail, &s.ink, &TidyOptions::default()).unwrap();
        let moved = report.moved.iter().find(|m| m.owner == "R1").unwrap();
        assert!(moved.place.starts_with("below"), "{moved:?}");
        assert!(report.findings_after.is_empty(), "{:?}", report.findings_after);
        assert!(!plan.operations.is_empty());
    }

    #[test]
    fn a_text_with_no_room_stays_and_is_reported() {
        // A part filling the whole board.
        let mut s = setup(vec![(part("R1", 10.0, 10.0), p(10.0, 10.0))]);
        s.board.outline = Some(r(8.0, 9.0, 12.0, 11.0));
        let e = plan_tidy(&s.board, &s.detail, &s.ink, &TidyOptions::default()).unwrap_err();
        assert!(e.message.contains("no free place"), "{}", e.message);
    }

    /// R1 with its reference on its pads in a slot between two tall neighbours, `gap` mm of free
    /// board above it and none below.
    fn slot(free: f64) -> Setup {
        let wall = |r: &str, x: f64| {
            let mut f = part(r, x, 10.0);
            f.pads.clear();
            f.courtyard = Some(super::Rect::from_points([p(x - 1.0, 0.0), p(x + 1.0, 20.0)]).unwrap());
            f
        };
        let mut s = setup(vec![
            (part("R1", 10.0, 10.0), p(10.0, 10.0)),
            (wall("U1", 7.4), p(2.0, 2.0)),
            (wall("U2", 12.6), p(25.0, 2.0)),
        ]);
        s.board.outline = Some(r(0.0, 9.25 - free, 30.0, 10.9));
        // Only R1's text is on the board.
        s.detail.footprints[1].texts.clear();
        s.detail.footprints[2].texts.clear();
        s
    }

    #[test]
    fn a_text_is_turned_or_made_smaller_only_when_asked() {
        // 1.2 mm above the part, less two gaps: 0.8 mm for ink 1.15 mm tall.
        let s = slot(1.2);
        let tidy = |s: &Setup, o: TidyOptions| plan_tidy(&s.board, &s.detail, &s.ink, &o);
        let e = tidy(&s, TidyOptions::default()).unwrap_err();
        assert!(e.message.contains("min_height_mm"), "{}", e.message);
        let small = TidyOptions {
            min_height: Some(n(0.6)),
            ..TidyOptions::default()
        };
        let (plan, report) = tidy(&s, small).unwrap();
        assert_eq!(report.moved[0].height, Some(n(0.6)));
        assert!(report.findings_after.is_empty(), "{:?}", report.findings_after);
        let BoardOp::EditText { to, .. } = &plan.operations[0] else {
            panic!()
        };
        assert_eq!((to.height, to.thickness), (n(0.6), Nm(MIN_SILK_STROKE_NM)));

        // Room for a wide text turned on its side, not for one that lies flat.
        let mut s = slot(3.0);
        let wide = Rect {
            min: p(10.0 - 1.3, 10.0 - 0.575),
            max: p(10.0 + 1.3, 10.0 + 0.575),
        };
        s.ink.insert("t-R1".into(), wide);
        // The anchor sits 0.1 mm right of the ink's centre.
        s.detail.footprints[0].texts[0].at = p(10.1, 10.0);
        for f in &mut s.board.footprints[1..] {
            let c = f.courtyard.unwrap();
            f.courtyard = Some(c.inflate(n(0.35)));
        }
        assert!(tidy(&s, TidyOptions::default()).is_err());
        let turn = TidyOptions {
            turn: true,
            ..TidyOptions::default()
        };
        let (plan, report) = tidy(&s, turn).unwrap();
        assert!(report.moved[0].turned && report.moved[0].height.is_none());
        let BoardOp::EditText { to, .. } = &plan.operations[0] else {
            panic!()
        };
        assert_eq!(to.angle_deg, 90.0);
        // Turned counter-clockwise, right of the centre becomes above it.
        assert_eq!(to.at.x, n(10.0));
        assert_eq!(to.at.y, n(9.25 - 0.2 - 1.3 - 0.1));
    }

    #[test]
    fn a_text_that_fits_nowhere_can_be_hidden() {
        let s = slot(0.5);
        let hide = TidyOptions {
            hide_unplaced: true,
            ..TidyOptions::default()
        };
        let (plan, report) = plan_tidy(&s.board, &s.detail, &s.ink, &hide).unwrap();
        assert_eq!(
            (report.hidden.len(), report.unplaced.len(), report.moved.len()),
            (1, 0, 0)
        );
        assert!(report.findings_after.is_empty());
        assert!(matches!(&plan.operations[0], BoardOp::EditText { to, .. } if !to.visible));
    }

    #[test]
    fn a_text_gives_way_to_one_that_has_nowhere_else() {
        // R1 and R2 side by side with one free strip each side of the pair: R2's text already took
        // the only place R1 could have.
        let mut s = setup(vec![
            (part("R1", 10.0, 10.0), p(10.0, 10.0)),
            (part("R2", 13.2, 10.0), p(13.2, 10.0)),
        ]);
        s.board.outline = Some(r(8.3, 7.5, 19.0, 10.9));
        let (_, report) = plan_tidy(&s.board, &s.detail, &s.ink, &TidyOptions::default()).unwrap();
        assert_eq!(report.moved.len(), 2, "{report:?}");
        assert!(report.findings_after.is_empty(), "{:?}", report.findings_after);
    }

    #[test]
    fn tidy_options() {
        let s = setup(vec![
            (part("R1", 10.0, 10.0), p(10.0, 10.0)),
            (part("R3", 5.0, 15.0), p(5.0, 13.6)),
        ]);
        // Nothing wrong with R3: refused unless all: true.
        let only = TidyOptions {
            references: vec!["R3".into()],
            ..TidyOptions::default()
        };
        assert!(plan_tidy(&s.board, &s.detail, &s.ink, &only).is_err());
        let all = TidyOptions {
            references: vec!["R3".into()],
            all: true,
            ..TidyOptions::default()
        };
        let (plan, _) = plan_tidy(&s.board, &s.detail, &s.ink, &all).unwrap();
        assert_eq!(plan.operations.len(), 1);
        let missing = TidyOptions {
            references: vec!["R9".into()],
            ..TidyOptions::default()
        };
        assert!(plan_tidy(&s.board, &s.detail, &s.ink, &missing)
            .unwrap_err()
            .message
            .contains("R9"));
        let mut locked = s.board.clone();
        locked.footprints[0].locked = true;
        let e = plan_tidy(&locked, &s.detail, &s.ink, &TidyOptions::default()).unwrap_err();
        assert!(e.message.contains("locked"), "{}", e.message);
    }

    fn request(s: &str, layer: &str, x: f64, y: f64) -> TextRequest {
        TextRequest {
            text: s.into(),
            layer: layer.into(),
            at: p(x, y),
            height: n(1.0),
            thickness: n(0.15),
            angle_deg: 0.0,
            knockout: false,
        }
    }

    #[test]
    fn board_text_is_checked_and_planned() {
        let s = setup(vec![(part("R1", 10.0, 10.0), p(10.0, 8.6))]);
        let v = request("V1.0", "F.SilkS", 20.0, 15.0);
        let back = request("REV A", "B.SilkS", 20.0, 5.0);
        let plan = plan_board_text(
            &s.board,
            &s.detail,
            &s.ink,
            &[(v.clone(), Some(ink_at(v.at))), (back.clone(), Some(ink_at(back.at)))],
            &[],
        )
        .unwrap();
        assert_eq!(plan.kind, "silk_text");
        assert!(plan.warnings.is_empty(), "{:?}", plan.warnings);
        let BoardOp::AddText { mirrored, .. } = &plan.operations[1] else {
            panic!()
        };
        assert!(*mirrored, "back-side text is mirrored");
        // On R1's pads and past the edge: warnings, not refusals.
        let on_pads = request("X", "F.SilkS", 10.0, 10.0);
        let edge = request("EDGE", "F.SilkS", 29.8, 10.0);
        let plan = plan_board_text(
            &s.board,
            &s.detail,
            &s.ink,
            &[
                (on_pads.clone(), Some(ink_at(on_pads.at))),
                (edge.clone(), Some(ink_at(edge.at))),
            ],
            &[],
        )
        .unwrap();
        assert!(
            plan.warnings.iter().any(|w| w.contains("covers pads R1.1")),
            "{:?}",
            plan.warnings
        );
        assert!(
            plan.warnings.iter().any(|w| w.contains("past the board edge")),
            "{:?}",
            plan.warnings
        );
        // Copper text on a pad is a short: refused.
        let cu = request("CU", "F.Cu", 10.0, 10.0);
        let e = plan_board_text(&s.board, &s.detail, &s.ink, &[(cu.clone(), Some(ink_at(cu.at)))], &[]).unwrap_err();
        assert!(e.message.contains("short"), "{}", e.message);
    }

    #[test]
    fn board_text_refusals() {
        let s = setup(vec![(part("R1", 10.0, 10.0), p(10.0, 8.6))]);
        let ok = Some(ink_at(p(20.0, 15.0)));
        let try_one = |r: TextRequest| plan_board_text(&s.board, &s.detail, &s.ink, &[(r, ok)], &[]);
        assert!(try_one(request("", "F.SilkS", 20.0, 15.0)).is_err());
        assert!(try_one(request("A\nB", "F.SilkS", 20.0, 15.0)).is_err());
        assert!(try_one(request("A", "Edge.Cuts", 20.0, 15.0)).is_err());
        let mut tall = request("A", "F.SilkS", 20.0, 15.0);
        tall.height = n(30.0);
        assert!(try_one(tall).is_err());
        let mut knock = request("A", "F.SilkS", 20.0, 15.0);
        knock.knockout = true;
        assert!(try_one(knock).is_err());
        assert!(plan_board_text(&s.board, &s.detail, &s.ink, &[], &[]).is_err());
        // Footprint text is not removed here; unknown ids are refused.
        let e = plan_board_text(&s.board, &s.detail, &s.ink, &[], &["t-R1".into()]).unwrap_err();
        assert!(e.message.contains("pcb_footprint_edit_plan"), "{}", e.message);
        assert!(plan_board_text(&s.board, &s.detail, &s.ink, &[], &["nope".into()]).is_err());
    }

    #[test]
    fn board_text_is_read_back() {
        let mut d = BoardDetail::default();
        let ops = vec![
            BoardOp::AddText {
                text: "V1.0".into(),
                layer: "F.SilkS".into(),
                at: p(20.0, 15.0),
                height: n(1.0),
                thickness: n(0.15),
                angle_deg: 0.0,
                mirrored: false,
                knockout: false,
                ink: ink_at(p(20.0, 15.0)),
            },
            BoardOp::RemoveText {
                id: "old".into(),
                text: "OLD".into(),
                layer: "F.SilkS".into(),
            },
        ];
        d.texts.push(text("old", "text", "OLD", p(1.0, 1.0)));
        let problems = verify_text(&ops, &d);
        assert_eq!(problems.len(), 2, "{problems:?}");
        d.texts = vec![text("new", "text", "V1.0", p(20.0, 15.0))];
        assert!(verify_text(&ops, &d).is_empty());
    }
}
