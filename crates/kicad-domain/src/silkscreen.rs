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
}

impl Default for TidyOptions {
    fn default() -> Self {
        TidyOptions {
            references: Vec::new(),
            all: false,
            gap: Nm((DEFAULT_GAP_MM * 1e6) as i64),
            allow_locked: false,
            values: true,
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
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TidyReport {
    pub findings_before: Vec<SilkFinding>,
    pub moved: Vec<TidyMove>,
    pub unplaced: Vec<TidyMove>,
    /// The findings with the moved text in its new places.
    pub findings_after: Vec<SilkFinding>,
}

/// Places around a footprint's box for text of size `w` x `h`, as ink centres, nearest rings first.
fn candidates(around: Rect, w: Nm, h: Nm, gap: Nm) -> Vec<(String, Point)> {
    let cx = Nm((around.min.x.0 + around.max.x.0) / 2);
    let cy = Nm((around.min.y.0 + around.max.y.0) / 2);
    let mut out = Vec::new();
    for ring in 0..3 {
        let extra = Nm(ring * (h.0 + gap.0));
        let above = around.min.y - gap - extra - Nm(h.0 / 2);
        let below = around.max.y + gap + extra + Nm(h.0 / 2);
        let left = around.min.x - gap - extra - Nm(w.0 / 2);
        let right = around.max.x + gap + extra + Nm(w.0 / 2);
        let label = |s: &str| {
            if ring == 0 {
                s.to_owned()
            } else {
                format!("{s} (further out)")
            }
        };
        out.push((label("above"), Point::new(cx, above)));
        out.push((label("below"), Point::new(cx, below)));
        out.push((label("left"), Point::new(left, cy)));
        out.push((label("right"), Point::new(right, cy)));
        // Along the top and bottom edges, flush with a corner.
        let (xl, xr) = (around.min.x + Nm(w.0 / 2), around.max.x - Nm(w.0 / 2));
        out.push((label("above, left"), Point::new(xl, above)));
        out.push((label("above, right"), Point::new(xr, above)));
        out.push((label("below, left"), Point::new(xl, below)));
        out.push((label("below, right"), Point::new(xr, below)));
        // Past the corners.
        out.push((label("above left corner"), Point::new(left, above)));
        out.push((label("above right corner"), Point::new(right, above)));
        out.push((label("below left corner"), Point::new(left, below)));
        out.push((label("below right corner"), Point::new(right, below)));
    }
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
    for i in order {
        let t = texts[i].clone();
        let owner = t.owner.clone().expect("owned");
        let Some(f) = board.footprints.iter().find(|f| f.reference == owner) else {
            continue;
        };
        let was = if before[i].any() {
            before[i].describe()
        } else {
            "no problem (all: true)".to_owned()
        };
        let stay = |place: String| TidyMove {
            owner: owner.clone(),
            field: t.field.clone(),
            to: None,
            was: was.clone(),
            place,
        };
        if f.locked && !options.allow_locked {
            report
                .unplaced
                .push(stay("its footprint is locked; pass allow_locked: true".to_owned()));
            continue;
        }
        if t.detail.locked {
            report.unplaced.push(stay("the text is locked".to_owned()));
            continue;
        }
        let Some(around) = f.courtyard.or_else(|| f.extent()) else {
            report.unplaced.push(stay(
                "the footprint has no courtyard or pads to place around".to_owned(),
            ));
            continue;
        };
        let (w, h) = (t.ink.width(), t.ink.height());
        let offset = t.detail.at - centre(t.ink);
        let copper = copper_of(&t.layer);
        let pads = pads_on(board, copper);
        let parts = parts_on(board, !front(&t.layer));
        let fits = |ink: Rect, texts: &[SilkText]| {
            outline.is_none_or(|o| inside(o, ink))
                && !pads.iter().any(|(_, c)| c.inflate(gap).overlaps(ink))
                && !parts.iter().any(|(_, c)| c.overlaps(ink))
                && !texts
                    .iter()
                    .any(|o| o.id != t.id && o.layer == t.layer && o.ink.inflate(gap).overlaps(ink))
        };
        let now = centre(t.ink);
        let mut best: Option<(f64, String, Point)> = None;
        for (place, c) in candidates(around, w, h, gap) {
            let ink_at = Rect {
                min: Point::new(c.x - Nm(w.0 / 2), c.y - Nm(h.0 / 2)),
                max: Point::new(c.x - Nm(w.0 / 2) + w, c.y - Nm(h.0 / 2) + h),
            };
            if fits(ink_at, &texts) {
                let d = distance(c, now);
                if best.as_ref().is_none_or(|(bd, _, _)| d < *bd) {
                    best = Some((d, place, c));
                }
            }
        }
        let Some((_, place, c)) = best else {
            report.unplaced.push(stay(
                "no free place around the part; make the text smaller or move it to F.Fab with pcb_footprint_edit_plan"
                    .to_owned(),
            ));
            continue;
        };
        let anchor = c + offset;
        let from = TextValues::of(&t.detail);
        let to = TextValues {
            at: anchor,
            ..from.clone()
        };
        let shift = anchor - t.detail.at;
        texts[i].ink = t.ink.translate(shift);
        texts[i].detail.at = anchor;
        ops.push(BoardOp::EditText {
            reference: owner.clone(),
            id: f.id.clone(),
            field: if t.field == "Reference" { "Reference" } else { "Value" },
            from,
            to,
        });
        report.moved.push(TidyMove {
            owner: owner.clone(),
            field: t.field.clone(),
            to: Some(anchor),
            was,
            place,
        });
    }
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
