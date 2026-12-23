// SPDX-License-Identifier: GPL-3.0-or-later
//! Adding a plan's items to a schematic file. New text is inserted at two places (the end of
//! `lib_symbols`, and before `sheet_instances`); every other byte of the file stays as it was.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use kicad_domain::plan::{FieldChange, Operation, OperationPlan, PropertyChange, RemovedKind, SymbolMove};
use kicad_domain::schematic::ShapeKind;
use kicad_domain::text::{level_power_name, HAlign, VAlign};
use kicad_domain::{Dir, LibraryId, Nm, Orientation, Point};

use crate::node::{mm, quote, Kind, Node};
use crate::sch::{Document, PlacedSymbol};
use crate::sym::describe;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EmitError {
    #[error("no definition for {0}")]
    MissingDefinition(String),
    #[error("a symbol is rotated by something other than a multiple of 90 degrees")]
    BadRotation,
    #[error("the file has no place to add items: {0}")]
    NoInsertPoint(&'static str),
    #[error("the file has no {0} with id {1}")]
    ItemNotFound(&'static str, String),
    #[error("a place in the file cannot be moved: {0}")]
    BadPlace(String),
}

fn atom(s: impl Into<String>) -> Node {
    Node::atom(s)
}

fn item(head: &str, args: Vec<Node>) -> Node {
    let mut items = vec![Node::atom(head)];
    items.extend(args);
    Node::list(items)
}

fn word(head: &str, value: &str) -> Node {
    item(head, vec![atom(value)])
}

fn num(nm: Nm) -> Node {
    atom(mm(nm.0))
}

fn uuid() -> Node {
    item("uuid", vec![Node::string(uuid::Uuid::new_v4().to_string())])
}

fn at(p: Point, angle: u16) -> Node {
    item("at", vec![num(p.x), num(p.y), atom(angle.to_string())])
}

fn library_id_text(id: &LibraryId) -> String {
    format!("{}:{}", id.library(), id.entry())
}

fn effects_default() -> Node {
    item(
        "effects",
        vec![item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])])],
    )
}

/// The library property's text style. KiCad stores a field's angle and justification relative to
/// its symbol and applies the symbol's rotation and mirroring when drawing, so they are copied as
/// they are.
fn effects(def: &Node) -> Node {
    def.child("effects").cloned().unwrap_or_else(effects_default)
}

/// One field of a placed symbol, positioned from the library's offset the way KiCad does.
fn property(def: &Node, text: &str, origin: Point, o: Orientation) -> Result<Node, EmitError> {
    let name = def.arg_text(0).unwrap_or_default();
    let lib_at = def.child("at");
    let coord = |i: usize| lib_at.and_then(|a| a.arg_f64(i)).unwrap_or(0.0);
    // Library offsets are y-up; sheet axes are y-down.
    let local = Point::new(
        Nm((coord(0) * 1e6).round() as i64),
        Nm((-coord(1) * 1e6).round() as i64),
    );
    let world = origin + o.apply(local).ok_or(EmitError::BadRotation)?;
    let angle = coord(2).rem_euclid(360.0).round() as u16;

    let mut items = vec![
        atom("property"),
        Node::string(name),
        Node::string(text),
        at(world, angle),
    ];
    if def.child_text("hide") == Some("yes") {
        items.push(word("hide", "yes"));
    }
    items.push(word("show_name", def.child_text("show_name").unwrap_or("no")));
    items.push(word(
        "do_not_autoplace",
        def.child_text("do_not_autoplace").unwrap_or("no"),
    ));
    items.push(effects(def));
    Ok(Node::list(items))
}

struct Placement<'a> {
    id: &'a LibraryId,
    reference: &'a str,
    value: &'a str,
    footprint: Option<&'a str>,
    /// Datasheet, Description, and custom fields to write (custom ones hidden).
    fields: Option<&'a BTreeMap<String, String>>,
    position: Point,
    orientation: Orientation,
}

/// A field the library does not define: hidden, at the part's origin, in the default text style.
fn custom_property(name: &str, text: &str, origin: Point) -> Node {
    Node::list(vec![
        atom("property"),
        Node::string(name),
        Node::string(text),
        at(origin, 0),
        word("hide", "yes"),
        word("show_name", "no"),
        word("do_not_autoplace", "no"),
        effects_default(),
    ])
}

fn symbol_node(def: &Node, p: &Placement, sheet: &str, project: &str) -> Result<Node, EmitError> {
    // Mirroring both ways is a half turn.
    let mut o = p.orientation;
    if o.mirror_x && o.mirror_y {
        o = Orientation {
            rotation_deg: (o.rotation_deg + 180) % 360,
            mirror_x: false,
            mirror_y: false,
        };
    }
    let mut items = vec![
        atom("symbol"),
        item("lib_id", vec![Node::string(library_id_text(p.id))]),
        at(p.position, o.rotation_deg),
    ];
    if o.mirror_x {
        items.push(word("mirror", "x"));
    } else if o.mirror_y {
        items.push(word("mirror", "y"));
    }
    let flag = |name: &str, default: &str| word(name, def.child_text(name).unwrap_or(default));
    items.extend([
        word("unit", "1"),
        word("body_style", "1"),
        flag("exclude_from_sim", "no"),
        flag("in_bom", "yes"),
        flag("on_board", "yes"),
        flag("in_pos_files", "yes"),
        word("dnp", "no"),
        word("fields_autoplaced", "yes"),
        uuid(),
    ]);
    let mut written = BTreeSet::new();
    for name in ["Reference", "Value", "Footprint", "Datasheet", "Description"] {
        let Some(field) = def.children("property").find(|f| f.arg_text(0) == Some(name)) else {
            continue;
        };
        written.insert(name);
        let text = match name {
            "Reference" => p.reference,
            "Value" => p.value,
            "Footprint" => p.footprint.unwrap_or_else(|| field.arg_text(1).unwrap_or_default()),
            other => p
                .fields
                .and_then(|f| f.get(other))
                .map(String::as_str)
                .unwrap_or_else(|| field.arg_text(1).unwrap_or_default()),
        };
        let mut node = property(field, text, p.position, o)?;
        if name == "Value" && p.reference.starts_with("#PWR") {
            let place = node.child("at").and_then(|a| {
                let coord = |i| a.arg_f64(i).map(|mm| Nm((mm * 1e6).round() as i64));
                level_power_name(text, p.position, Point::new(coord(0)?, coord(1)?), o)
            });
            if let (Some(place), Kind::List(parts)) = (place, &mut node.kind) {
                parts[3] = at(place, 90);
            }
        }
        items.push(node);
    }
    // Fields the library symbol has no property for: added hidden, after the standard ones.
    for (name, text) in p.fields.into_iter().flatten() {
        if !written.contains(name.as_str()) {
            items.push(custom_property(name, text, p.position));
        }
    }
    let mut seen = BTreeSet::new();
    for pin in describe(p.id, def).pins.iter().filter(|pin| pin.unit <= 1) {
        if seen.insert(pin.number.clone()) {
            items.push(item("pin", vec![Node::string(&pin.number), uuid()]));
        }
    }
    items.push(item(
        "instances",
        vec![item(
            "project",
            vec![
                Node::string(project),
                item(
                    "path",
                    vec![
                        Node::string(format!("/{sheet}")),
                        item("reference", vec![Node::string(p.reference)]),
                        word("unit", "1"),
                    ],
                ),
            ],
        )],
    ));
    Ok(Node::list(items))
}

fn wire_node(a: Point, b: Point) -> Node {
    item(
        "wire",
        vec![
            item(
                "pts",
                vec![
                    item("xy", vec![num(a.x), num(a.y)]),
                    item("xy", vec![num(b.x), num(b.y)]),
                ],
            ),
            item("stroke", vec![word("width", "0"), word("type", "default")]),
            uuid(),
        ],
    )
}

fn label_node(net: &str, position: Point, direction: Dir) -> Node {
    // The text extends away from the anchor in `direction`.
    let (angle, side) = match direction {
        Dir::Right => (0, "left"),
        Dir::Up => (90, "left"),
        Dir::Left => (180, "right"),
        Dir::Down => (270, "right"),
    };
    item(
        "label",
        vec![
            Node::string(net),
            at(position, angle),
            item(
                "effects",
                vec![
                    item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])]),
                    item("justify", vec![atom(side), atom("bottom")]),
                ],
            ),
            uuid(),
        ],
    )
}

/// A global or hierarchical label (Phase 17), as KiCad writes it: the shape, the text running
/// away from the anchor, and for a global label the (empty) intersheet references property.
fn port_label_node(
    net: &str,
    position: Point,
    direction: Dir,
    scope: kicad_domain::hierarchy::LabelScope,
    shape: kicad_domain::schematic::LabelShape,
) -> Node {
    let (angle, side) = match direction {
        Dir::Right => (0, "left"),
        Dir::Up => (90, "left"),
        Dir::Left => (180, "right"),
        Dir::Down => (270, "right"),
    };
    let global = scope == kicad_domain::hierarchy::LabelScope::Global;
    let mut args = vec![
        Node::string(net),
        item("shape", vec![atom(shape.file_word())]),
        at(position, angle),
        item(
            "effects",
            vec![
                item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])]),
                item("justify", vec![atom(side)]),
            ],
        ),
        uuid(),
    ];
    if global {
        args.push(item(
            "property",
            vec![
                Node::string("Intersheetrefs"),
                Node::string(""),
                at(position, 0),
                item("hide", vec![atom("yes")]),
                item(
                    "effects",
                    vec![item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])])],
                ),
            ],
        ));
    }
    item(if global { "global_label" } else { "hierarchical_label" }, args)
}

/// `(justify …)` words for an anchor; none when text is centred both ways.
fn justify_words(h: HAlign, v: VAlign) -> Vec<&'static str> {
    let mut words = Vec::new();
    match h {
        HAlign::Left => words.push("left"),
        HAlign::Right => words.push("right"),
        HAlign::Center => {}
    }
    match v {
        VAlign::Top => words.push("top"),
        VAlign::Bottom => words.push("bottom"),
        VAlign::Center => {}
    }
    words
}

fn text_node(text: &str, position: Point, size: Nm, angle: u16, h: HAlign, v: VAlign) -> Node {
    let mut effects = vec![item("font", vec![item("size", vec![num(size), num(size)])])];
    let words = justify_words(h, v);
    if !words.is_empty() {
        effects.push(item("justify", words.into_iter().map(atom).collect()));
    }
    item(
        "text",
        vec![
            Node::string(text),
            word("exclude_from_sim", "no"),
            at(position, angle),
            item("effects", effects),
            uuid(),
        ],
    )
}

fn shape_node(kind: ShapeKind, stroke: kicad_domain::schematic::Stroke, filled: bool) -> Node {
    let mut line = vec![
        item("width", vec![num(stroke.width)]),
        word("type", stroke.style.file_word()),
    ];
    if let Some(c) = stroke.color {
        // As KiCad writes it: 0 to 255 for the colour, 0 to 1 for the opacity.
        let opacity = (f64::from(c.a) / 255.0 * 1e4).round() / 1e4;
        line.push(item(
            "color",
            vec![
                atom(c.r.to_string()),
                atom(c.g.to_string()),
                atom(c.b.to_string()),
                atom(opacity.to_string()),
            ],
        ));
    }
    let stroke = item("stroke", line);
    let fill = item("fill", vec![word("type", if filled { "outline" } else { "none" })]);
    let xy = |p: Point| item("xy", vec![num(p.x), num(p.y)]);
    match kind {
        ShapeKind::Rectangle { min, max } => item(
            "rectangle",
            vec![
                item("start", vec![num(min.x), num(min.y)]),
                item("end", vec![num(max.x), num(max.y)]),
                stroke,
                fill,
                uuid(),
            ],
        ),
        ShapeKind::Circle { center, radius } => item(
            "circle",
            vec![
                item("center", vec![num(center.x), num(center.y)]),
                item("radius", vec![num(radius)]),
                stroke,
                fill,
                uuid(),
            ],
        ),
        ShapeKind::Line { start, end } => item(
            "polyline",
            vec![item("pts", vec![xy(start), xy(end)]), stroke, fill, uuid()],
        ),
    }
}

fn junction_node(position: Point) -> Node {
    item(
        "junction",
        vec![
            item("at", vec![num(position.x), num(position.y)]),
            word("diameter", "0"),
            item("color", vec![atom("0"), atom("0"), atom("0"), atom("0")]),
            uuid(),
        ],
    )
}

fn no_connect_node(position: Point) -> Node {
    item(
        "no_connect",
        vec![item("at", vec![num(position.x), num(position.y)]), uuid()],
    )
}

/// Where to insert lines so they end up just before the closing parenthesis of `list`.
fn before_close(text: &str, list: &Node, lines: &str) -> (usize, String) {
    let close = list.span.end - 1;
    match text[..close].rfind('\n') {
        Some(nl) if text[nl + 1..close].chars().all(|c| c == ' ' || c == '\t') => (nl + 1, lines.to_owned()),
        _ => (close, format!("\n{lines}\t")),
    }
}

/// A change to the original text: replace `range` with `text` (an insertion has an empty range).
struct Edit {
    range: Range<usize>,
    text: String,
}

/// The range to delete for `node`: its own line when it is alone on it.
fn removal_range(text: &str, node: &Node) -> Range<usize> {
    let mut start = node.span.start;
    if let Some(nl) = text[..start].rfind('\n') {
        if text[nl + 1..start].chars().all(|c| c == ' ' || c == '\t') {
            start = nl + 1;
        }
    }
    let mut end = node.span.end;
    if text[end..].starts_with("\r\n") {
        end += 2;
    } else if text[end..].starts_with('\n') {
        end += 1;
    }
    start..end
}

/// The transform a symbol is written with: mirroring both ways is a half turn.
fn normalized(o: Orientation) -> Orientation {
    if o.mirror_x && o.mirror_y {
        Orientation {
            rotation_deg: (o.rotation_deg + 180) % 360,
            mirror_x: false,
            mirror_y: false,
        }
    } else {
        o
    }
}

fn at_text(p: Point, angle: &str) -> String {
    format!("(at {} {} {angle})", mm(p.x.0), mm(p.y.0))
}

fn sheet_point(at: &Node) -> Option<Point> {
    Some(Point::new(
        Nm((at.arg_f64(0)? * 1e6).round() as i64),
        Nm((at.arg_f64(1)? * 1e6).round() as i64),
    ))
}

/// The edits that move one symbol and carry its fields along: each field keeps its place relative
/// to the symbol, turned the way the symbol turns.
fn move_edits(text: &str, node: &Node, from: &PlacedSymbol, to: &SymbolMove) -> Result<Vec<Edit>, EmitError> {
    let (old_o, new_o) = (normalized(from.orientation), normalized(to.orientation));
    let mut edits = Vec::new();
    let at = node
        .child("at")
        .ok_or(EmitError::NoInsertPoint("a symbol without a position"))?;
    edits.push(Edit {
        range: at.span.clone(),
        text: at_text(to.to, &new_o.rotation_deg.to_string()),
    });
    let wanted = if new_o.mirror_x {
        Some("x")
    } else if new_o.mirror_y {
        Some("y")
    } else {
        None
    };
    match (node.child("mirror"), wanted) {
        (Some(m), Some(axis)) => edits.push(Edit {
            range: m.span.clone(),
            text: format!("(mirror {axis})"),
        }),
        (Some(m), None) => edits.push(Edit {
            range: removal_range(text, m),
            text: String::new(),
        }),
        (None, Some(axis)) => edits.push(Edit {
            range: at.span.end..at.span.end,
            text: format!("\n\t\t(mirror {axis})"),
        }),
        (None, None) => {}
    }
    for property in node.children("property") {
        let Some(field_at) = property.child("at") else { continue };
        let Some(old_world) = sheet_point(field_at) else {
            continue;
        };
        let local = old_o.unapply(old_world - from.position).ok_or(EmitError::BadRotation)?;
        let new_world = to.to + new_o.apply(local).ok_or(EmitError::BadRotation)?;
        edits.push(Edit {
            range: field_at.span.clone(),
            text: at_text(new_world, field_at.arg_text(2).unwrap_or("0")),
        });
    }
    Ok(edits)
}

/// The edits that set fields of one symbol: existing text fields are replaced in place, flags
/// (`dnp`, `in_bom`, `on_board`) are rewritten, and fields the symbol does not have yet are added
/// after its last field, hidden, in the style its own fields use.
fn property_edits(text: &str, symbol: &Node, changes: &[&PropertyChange]) -> Result<Vec<Edit>, EmitError> {
    let mut edits = Vec::new();
    let mut additions = String::new();
    let position = symbol
        .child("at")
        .and_then(sheet_point)
        .ok_or(EmitError::NoInsertPoint("a symbol without a position"))?;
    // How this file hides a field: on the property, or inside its effects.
    let hide_in_effects = symbol
        .children("property")
        .any(|p| p.child("effects").is_some_and(|e| e.child("hide").is_some()));
    for change in changes {
        let flag = match change.name.as_str() {
            "DNP" => Some(("dnp", change.to.as_str())),
            "Exclude from BOM" => Some(("in_bom", if change.to == "yes" { "no" } else { "yes" })),
            "Exclude from board" => Some(("on_board", if change.to == "yes" { "no" } else { "yes" })),
            _ => None,
        };
        if let Some((head, value)) = flag {
            match symbol.child(head) {
                Some(existing) => edits.push(Edit {
                    range: existing.span.clone(),
                    text: format!("({head} {value})"),
                }),
                None => {
                    let anchor = symbol
                        .child("at")
                        .ok_or(EmitError::NoInsertPoint("a symbol without a position"))?;
                    edits.push(Edit {
                        range: anchor.span.end..anchor.span.end,
                        text: format!("\n\t\t({head} {value})"),
                    });
                }
            }
            continue;
        }
        match symbol
            .children("property")
            .find(|p| p.arg_text(0) == Some(change.name.as_str()))
        {
            Some(property) => {
                let value = property
                    .arg(1)
                    .ok_or_else(|| EmitError::ItemNotFound("property", change.name.clone()))?;
                edits.push(Edit {
                    range: value.span.clone(),
                    text: quote(&change.to),
                });
            }
            None => {
                let mut parts = vec![
                    Node::string(change.name.clone()),
                    Node::string(change.to.clone()),
                    at(position, 0),
                ];
                if !hide_in_effects {
                    parts.push(word("hide", "yes"));
                }
                parts.push(word("show_name", "no"));
                parts.push(word("do_not_autoplace", "no"));
                parts.push(if hide_in_effects {
                    item(
                        "effects",
                        vec![
                            item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])]),
                            word("hide", "yes"),
                        ],
                    )
                } else {
                    effects_default()
                });
                additions.push_str(&format!("\n\t\t{}", item("property", parts).render(2)));
            }
        }
    }
    if !additions.is_empty() {
        let last = symbol
            .children("property")
            .last()
            .ok_or(EmitError::NoInsertPoint("a symbol without fields"))?;
        edits.push(Edit {
            range: last.span.end..last.span.end,
            text: additions,
        });
    }
    let _ = text;
    Ok(edits)
}

/// The edits that put one field's text somewhere else, justify it differently, or hide it. The
/// text itself, its size, and its angle stay as they are.
fn field_edits(text: &str, symbol: &Node, change: &FieldChange) -> Result<Vec<Edit>, EmitError> {
    let property = symbol
        .children("property")
        .find(|p| p.arg_text(0) == Some(change.field.as_str()))
        .ok_or_else(|| EmitError::ItemNotFound("property", change.field.clone()))?;
    let field_at = property
        .child("at")
        .ok_or(EmitError::NoInsertPoint("a field without a position"))?;
    let mut edits = vec![Edit {
        range: field_at.span.clone(),
        text: at_text(change.position, field_at.arg_text(2).unwrap_or("0")),
    }];
    if change.hide {
        if property.child_text("hide") != Some("yes") {
            edits.push(Edit {
                range: field_at.span.end..field_at.span.end,
                text: "\n\t\t\t(hide yes)".to_owned(),
            });
        }
        return Ok(edits);
    }
    let words = justify_words(change.h, change.v);
    if let Some(effects) = property.child("effects") {
        let justify = words.iter().map(|w| format!(" {w}")).collect::<String>();
        match (effects.child("justify"), words.is_empty()) {
            (Some(existing), false) => edits.push(Edit {
                range: existing.span.clone(),
                text: format!("(justify{justify})"),
            }),
            (Some(existing), true) => edits.push(Edit {
                range: removal_range(text, existing),
                text: String::new(),
            }),
            (None, false) => {
                let close = effects.span.end - 1;
                edits.push(Edit {
                    range: close..close,
                    text: format!("\t(justify{justify})\n\t\t\t"),
                });
            }
            (None, true) => {}
        }
    }
    Ok(edits)
}

/// `doc`'s text with the text of one property (`Value`, `Footprint`, …) of the symbol with this
/// uuid replaced; everything else is untouched.
pub fn set_property(doc: &Document, uuid: &str, name: &str, text: &str) -> Result<String, EmitError> {
    let symbol = doc
        .item("symbol", uuid)
        .ok_or_else(|| EmitError::ItemNotFound("symbol", uuid.to_owned()))?;
    let value = symbol
        .children("property")
        .find(|p| p.arg_text(0) == Some(name))
        .and_then(|p| p.arg(1))
        .ok_or_else(|| EmitError::ItemNotFound("property", name.to_owned()))?;
    let mut out = doc.text().to_owned();
    out.replace_range(value.span.clone(), &quote(text));
    Ok(out)
}

/// `doc`'s text with the plan's items added. `defs` holds a flattened definition (named
/// `library:name`) for every library symbol the plan places; those the file does not carry yet
/// are added to its `lib_symbols`. `project` names the project in the new symbols' instance data.
pub fn add_plan(
    doc: &Document,
    plan: &OperationPlan,
    defs: &BTreeMap<LibraryId, Node>,
    project: &str,
) -> Result<String, EmitError> {
    let text = doc.text();
    // New symbols get an instance record for the plan's sheet instance (Phase 17.5).
    let instance = plan
        .target_sheet
        .as_ref()
        .filter(|t| !t.is_root())
        .map(|t| t.uuid_path().trim_start_matches('/').to_owned());
    let sheet = instance.as_deref().unwrap_or(doc.uuid());
    let def_of = |id: &LibraryId| {
        defs.get(id)
            .or_else(|| doc.embedded(&library_id_text(id)))
            .ok_or_else(|| EmitError::MissingDefinition(library_id_text(id)))
    };

    let mut new_defs = String::new();
    let mut added: BTreeSet<&LibraryId> = BTreeSet::new();
    let mut items = String::new();
    for op in &plan.operations {
        let node = match op {
            Operation::PlaceSymbol {
                library_id,
                reference,
                value,
                footprint,
                fields,
                position,
                orientation,
                ..
            } => {
                let def = def_of(library_id)?;
                symbol_node(
                    def,
                    &Placement {
                        id: library_id,
                        reference,
                        value,
                        footprint: footprint.as_deref(),
                        fields: Some(fields),
                        position: *position,
                        orientation: *orientation,
                    },
                    sheet,
                    project,
                )?
            }
            Operation::PlacePowerSymbol {
                net,
                library_id,
                reference,
                position,
                orientation,
            } => {
                let def = def_of(library_id)?;
                symbol_node(
                    def,
                    &Placement {
                        id: library_id,
                        reference,
                        value: net,
                        footprint: None,
                        fields: None,
                        position: *position,
                        orientation: *orientation,
                    },
                    sheet,
                    project,
                )?
            }
            Operation::AddWire { start, end, .. } => wire_node(*start, *end),
            Operation::AddLabel {
                net,
                position,
                direction,
            } => label_node(net, *position, *direction),
            Operation::AddPortLabel {
                net,
                position,
                direction,
                scope,
                shape,
            } => port_label_node(net, *position, *direction, *scope, *shape),
            Operation::AddJunction { position } => junction_node(*position),
            Operation::AddNoConnect { position } => no_connect_node(*position),
            Operation::AddText {
                text,
                position,
                size,
                angle_deg,
                h,
                v,
            } => text_node(text, *position, *size, *angle_deg, *h, *v),
            Operation::AddShape { kind, stroke, filled } => shape_node(*kind, *stroke, *filled),
        };
        if let Operation::PlaceSymbol { library_id, .. } | Operation::PlacePowerSymbol { library_id, .. } = op {
            if doc.embedded(&library_id_text(library_id)).is_none() && added.insert(library_id) {
                new_defs.push_str(&format!("\t\t{}\n", def_of(library_id)?.render(2)));
            }
        }
        items.push_str(&format!("\t{}\n", node.render(1)));
    }

    let root = doc.root();
    let lib_symbols = root
        .child("lib_symbols")
        .ok_or(EmitError::NoInsertPoint("lib_symbols"))?;
    let mut edits: Vec<Edit> = Vec::new();
    let insertion = |(pos, text): (usize, String)| Edit { range: pos..pos, text };
    if !new_defs.is_empty() {
        edits.push(insertion(before_close(text, lib_symbols, &new_defs)));
    }

    // Existing items the plan deletes or moves.
    for removal in &plan.removals {
        let (head, what) = match removal.kind {
            RemovedKind::Wire => ("wire", "wire"),
            RemovedKind::Label => ("label", "label"),
            RemovedKind::Junction => ("junction", "junction"),
            RemovedKind::NoConnect => ("no_connect", "no-connect flag"),
            RemovedKind::PowerSymbol => ("symbol", "power symbol"),
            RemovedKind::Symbol => ("symbol", "part"),
            RemovedKind::Text => ("text", "text note"),
            RemovedKind::Shape => ("rectangle", "shape"),
            RemovedKind::GlobalLabel => ("global_label", "global label"),
            RemovedKind::HierLabel => ("hierarchical_label", "hierarchical label"),
        };
        let node = if removal.kind == RemovedKind::Shape {
            ["rectangle", "circle", "polyline"]
                .into_iter()
                .find_map(|head| doc.item(head, &removal.id))
        } else {
            doc.item(head, &removal.id)
        }
        .ok_or_else(|| EmitError::ItemNotFound(what, removal.id.clone()))?;
        edits.push(Edit {
            range: removal_range(text, node),
            text: String::new(),
        });
    }
    if !plan.moves.is_empty() {
        let placed = doc.symbols();
        for m in &plan.moves {
            let node = doc
                .item("symbol", &m.id)
                .ok_or_else(|| EmitError::ItemNotFound("symbol", m.id.clone()))?;
            let from = placed
                .iter()
                .find(|s| s.uuid.eq_ignore_ascii_case(&m.id))
                .ok_or_else(|| EmitError::ItemNotFound("symbol", m.id.clone()))?;
            edits.extend(move_edits(text, node, from, m)?);
        }
    }
    for change in &plan.field_changes {
        let node = doc
            .item("symbol", &change.id)
            .ok_or_else(|| EmitError::ItemNotFound("symbol", change.id.clone()))?;
        edits.extend(field_edits(text, node, change)?);
    }
    let mut by_symbol: BTreeMap<&str, Vec<&PropertyChange>> = BTreeMap::new();
    for change in &plan.property_changes {
        by_symbol.entry(change.id.as_str()).or_default().push(change);
    }
    for (id, changes) in by_symbol {
        let node = doc
            .item("symbol", id)
            .ok_or_else(|| EmitError::ItemNotFound("symbol", id.to_owned()))?;
        edits.extend(property_edits(text, node, &changes)?);
    }
    if !items.is_empty() {
        edits.push(insertion(match root.child("sheet_instances") {
            Some(sheet_instances) => {
                let start = sheet_instances.span.start;
                match text[..start].rfind('\n') {
                    Some(nl) if text[nl + 1..start].chars().all(|c| c == ' ' || c == '\t') => (nl + 1, items),
                    _ => (start, format!("{}\n\t", items.trim_start())),
                }
            }
            None => before_close(text, root, &items),
        }));
    }
    // Apply from the back so earlier offsets stay valid.
    edits.sort_by_key(|e| std::cmp::Reverse((e.range.start, e.range.end)));
    let mut out = text.to_owned();
    for edit in edits {
        out.replace_range(edit.range, &edit.text);
    }
    match plan.shift {
        Some(by) => shifted(&out, by),
        None => Ok(out),
    }
}

/// Root entries that hold no place on the sheet; every other one is drawn on it.
const NOT_DRAWN: [&str; 13] = [
    "version",
    "generator",
    "generator_version",
    "uuid",
    "paper",
    "title_block",
    "lib_symbols",
    "sheet_instances",
    "symbol_instances",
    "embedded_fonts",
    "embedded_files",
    "bus_alias",
    "group",
];

/// The whole drawing moved by one offset: every place in the file, whatever kind of item holds it.
fn shifted(text: &str, by: Point) -> Result<String, EmitError> {
    fn places(node: &Node, by: Point, edits: &mut Vec<Edit>) -> Result<(), EmitError> {
        let Kind::List(children) = &node.kind else {
            return Ok(());
        };
        if matches!(node.head(), Some("at" | "start" | "mid" | "end" | "center" | "xy")) {
            for (i, offset) in [(0, by.x), (1, by.y)] {
                let Some(n) = node.arg(i) else { continue };
                let Some(mm) = node.arg_text(i).and_then(|t| t.parse::<f64>().ok()) else {
                    continue;
                };
                let now = Nm::from_mm(mm)
                    .map_err(|_| EmitError::BadPlace(node.arg_text(i).unwrap_or_default().to_owned()))?;
                edits.push(Edit {
                    range: n.span.clone(),
                    text: num(now + offset).render(0),
                });
            }
            return Ok(());
        }
        children.iter().try_for_each(|c| places(c, by, edits))
    }
    let root = crate::node::parse(text).map_err(|e| EmitError::BadPlace(e.to_string()))?;
    let Kind::List(items) = &root.kind else {
        return Ok(text.to_owned());
    };
    let mut edits = Vec::new();
    for item in items
        .iter()
        .filter(|i| i.head().is_some_and(|h| !NOT_DRAWN.contains(&h)))
    {
        places(item, by, &mut edits)?;
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.range.start));
    let mut out = text.to_owned();
    for edit in edits {
        out.replace_range(edit.range, &edit.text);
    }
    Ok(out)
}

fn sheet_pin_node(pin: &kicad_domain::sheet_edit::NewSheetPin) -> Node {
    use kicad_domain::schematic::SheetSide;
    let (angle, side) = match pin.side {
        SheetSide::Left => (180, "left"),
        SheetSide::Right => (0, "right"),
        SheetSide::Top => (90, "right"),
        SheetSide::Bottom => (270, "left"),
    };
    item(
        "pin",
        vec![
            Node::string(&pin.name),
            atom(pin.shape.file_word()),
            at(pin.position, angle),
            uuid(),
            item(
                "effects",
                vec![
                    item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])]),
                    item("justify", vec![atom(side)]),
                ],
            ),
        ],
    )
}

#[allow(clippy::too_many_arguments)]
fn sheet_node(
    name: &str,
    file: &str,
    position: Point,
    size: Point,
    page: &str,
    pins: &[kicad_domain::sheet_edit::NewSheetPin],
    project: &str,
    parent_instance: &str,
) -> Node {
    let field = |label: &str, value: &str, p: Point, v: &str| {
        item(
            "property",
            vec![
                Node::string(label),
                Node::string(value),
                at(p, 0),
                item("show_name", vec![atom("no")]),
                item("do_not_autoplace", vec![atom("no")]),
                item(
                    "effects",
                    vec![
                        item("font", vec![item("size", vec![atom("1.27"), atom("1.27")])]),
                        item("justify", vec![atom("left"), atom(v)]),
                    ],
                ),
            ],
        )
    };
    let mut args = vec![
        item("at", vec![num(position.x), num(position.y)]),
        item("size", vec![num(size.x), num(size.y)]),
        word("exclude_from_sim", "no"),
        word("in_bom", "yes"),
        word("on_board", "yes"),
        word("dnp", "no"),
        item(
            "stroke",
            vec![item("width", vec![atom("0.1524")]), word("type", "solid")],
        ),
        item(
            "fill",
            vec![item("color", vec![atom("0"), atom("0"), atom("0"), atom("0.0000")])],
        ),
        uuid(),
        field(
            "Sheetname",
            name,
            Point::new(position.x, Nm(position.y.0 - 700_000)),
            "bottom",
        ),
        field(
            "Sheetfile",
            file,
            Point::new(position.x, Nm(position.y.0 + size.y.0 + 600_000)),
            "top",
        ),
    ];
    args.extend(pins.iter().map(sheet_pin_node));
    if !project.is_empty() {
        args.push(item(
            "instances",
            vec![item(
                "project",
                vec![
                    Node::string(project),
                    item(
                        "path",
                        vec![Node::string(parent_instance), item("page", vec![Node::string(page)])],
                    ),
                ],
            )],
        ));
    }
    item("sheet", args)
}

/// Sets symbols' references for one instance (Phase 17.6): `(symbol uuid, instance uuid path,
/// reference)`. The symbol's instance record for that path is changed, or added when it has none;
/// on the root instance the `Reference` property is set too.
pub fn set_instance_references(
    doc: &Document,
    changes: &[(String, String, String)],
    project: &str,
    root_instance: bool,
) -> Result<String, EmitError> {
    let text = doc.text();
    let mut edits = Vec::new();
    for (uuid, path, reference) in changes {
        let node = doc
            .item("symbol", uuid)
            .ok_or_else(|| EmitError::ItemNotFound("symbol", uuid.clone()))?;
        let record = node
            .child("instances")
            .into_iter()
            .flat_map(|i| i.children("project"))
            .flat_map(|p| p.children("path"))
            .find(|p| p.arg_text(0).is_some_and(|a| a.eq_ignore_ascii_case(path)));
        match record.and_then(|r| r.child("reference")) {
            Some(r) => edits.push(Edit {
                range: r.span.clone(),
                text: format!("(reference {})", crate::node::quote(reference)),
            }),
            None => {
                let unit = node.child_text("unit").unwrap_or("1");
                let lines = format!(
                    "				(path {}
					(reference {})
					(unit {unit})
				)
",
                    crate::node::quote(path),
                    crate::node::quote(reference)
                );
                let project_node = node
                    .child("instances")
                    .into_iter()
                    .flat_map(|i| i.children("project"))
                    .next();
                match (project_node, node.child("instances")) {
                    (Some(p), _) => {
                        let (pos, t) = before_close(text, p, &lines);
                        edits.push(Edit {
                            range: pos..pos,
                            text: t,
                        });
                    }
                    (None, Some(i)) => {
                        let block = format!(
                            "			(project {}
{lines}			)
",
                            crate::node::quote(project)
                        );
                        let (pos, t) = before_close(text, i, &block);
                        edits.push(Edit {
                            range: pos..pos,
                            text: t,
                        });
                    }
                    (None, None) => {
                        let block = format!(
                            "		(instances
			(project {}
{lines}			)
		)
",
                            crate::node::quote(project)
                        );
                        let (pos, t) = before_close(text, node, &block);
                        edits.push(Edit {
                            range: pos..pos,
                            text: t,
                        });
                    }
                }
            }
        }
        if root_instance {
            if let Some(value) = node
                .children("property")
                .find(|p| p.arg_text(0) == Some("Reference"))
                .and_then(|p| p.arg(1))
            {
                edits.push(Edit {
                    range: value.span.clone(),
                    text: crate::node::quote(reference),
                });
            }
        }
    }
    edits.sort_by_key(|e| std::cmp::Reverse((e.range.start, e.range.end)));
    let mut out = text.to_owned();
    for edit in edits {
        out.replace_range(edit.range, &edit.text);
    }
    Ok(out)
}

/// Writes sheet edits (Phase 17.4) into a sheet's text: new sheet symbols before the sheet's
/// instance list, pins added and removed, sheets moved (their pins and fields with them),
/// resized, renamed, and removed. `parent_instance` is the instance path the new sheets' page
/// records are made for (`/root-uuid` on the root).
pub fn apply_sheet_edits(
    doc: &Document,
    sheet_edits: &[kicad_domain::sheet_edit::SheetEdit],
    project: &str,
    parent_instance: &str,
) -> Result<String, EmitError> {
    use kicad_domain::sheet_edit::SheetEdit;
    let text = doc.text();
    let root = doc.root();
    let insertion = |(at, text): (usize, String)| Edit { range: at..at, text };
    let mut edits = Vec::new();
    let mut added = String::new();
    let sheet = |id: &str| {
        doc.item("sheet", id)
            .ok_or_else(|| EmitError::ItemNotFound("sheet", id.to_owned()))
    };
    for e in sheet_edits {
        match e {
            SheetEdit::Add {
                name,
                file,
                position,
                size,
                page,
                pins,
                ..
            } => {
                added.push_str(&format!(
                    "\t{}\n",
                    sheet_node(name, file, *position, *size, page, pins, project, parent_instance).render(1)
                ));
            }
            SheetEdit::AddPin { sheet_id, pin, .. } => {
                let node = sheet(sheet_id)?;
                let lines = format!("\t\t{}\n", sheet_pin_node(pin).render(2));
                edits.push(insertion(match node.child("instances") {
                    Some(instances) => {
                        let start = instances.span.start;
                        match text[..start].rfind('\n') {
                            Some(nl) if text[nl + 1..start].chars().all(|c| c == ' ' || c == '\t') => (nl + 1, lines),
                            _ => (start, format!("{}\n\t\t", lines.trim())),
                        }
                    }
                    None => before_close(text, node, &lines),
                }));
            }
            SheetEdit::RemovePin {
                sheet_id, pin_id, name, ..
            } => {
                let node = sheet(sheet_id)?;
                let pin = node
                    .children("pin")
                    .find(|p| {
                        p.child_text("uuid").is_some_and(|u| u.eq_ignore_ascii_case(pin_id))
                            || p.arg_text(0) == Some(name.as_str())
                    })
                    .ok_or_else(|| EmitError::ItemNotFound("sheet pin", name.clone()))?;
                edits.push(Edit {
                    range: removal_range(text, pin),
                    text: String::new(),
                });
            }
            SheetEdit::Move { sheet_id, to, size, .. } => {
                let node = sheet(sheet_id)?;
                let at_node = node
                    .child("at")
                    .ok_or(EmitError::NoInsertPoint("a sheet without a position"))?;
                let from = sheet_point(at_node).ok_or(EmitError::NoInsertPoint("a sheet without a position"))?;
                let old_size = node.child("size").and_then(sheet_point).unwrap_or_default();
                let new_size = size.unwrap_or(old_size);
                let d = *to - from;
                let grow = new_size - old_size;
                edits.push(Edit {
                    range: at_node.span.clone(),
                    text: format!("(at {} {})", mm(to.x.0), mm(to.y.0)),
                });
                if let (Some(s), Some(_)) = (node.child("size"), size) {
                    edits.push(Edit {
                        range: s.span.clone(),
                        text: format!("(size {} {})", mm(new_size.x.0), mm(new_size.y.0)),
                    });
                }
                for pin in node.children("pin") {
                    let Some(pa) = pin.child("at") else { continue };
                    let Some(p) = sheet_point(pa) else { continue };
                    let angle = pa.arg_text(2).unwrap_or("0");
                    // Pins on the right and bottom edges follow the edge when the sheet grows.
                    let extra = match angle {
                        "0" => Point::new(grow.x, Nm(0)),
                        "270" => Point::new(Nm(0), grow.y),
                        _ => Point::default(),
                    };
                    edits.push(Edit {
                        range: pa.span.clone(),
                        text: at_text(p + d + extra, angle),
                    });
                }
                for property in node.children("property") {
                    let Some(fa) = property.child("at") else { continue };
                    let Some(p) = sheet_point(fa) else { continue };
                    let extra = if property.arg_text(0) == Some("Sheetfile") {
                        Point::new(Nm(0), grow.y)
                    } else {
                        Point::default()
                    };
                    edits.push(Edit {
                        range: fa.span.clone(),
                        text: at_text(p + d + extra, fa.arg_text(2).unwrap_or("0")),
                    });
                }
            }
            SheetEdit::Rename { sheet_id, to, .. } => {
                let node = sheet(sheet_id)?;
                let value = node
                    .children("property")
                    .find(|p| matches!(p.arg_text(0), Some("Sheetname") | Some("Sheet name")))
                    .and_then(|p| p.arg(1))
                    .ok_or_else(|| EmitError::ItemNotFound("sheet name", sheet_id.clone()))?;
                edits.push(Edit {
                    range: value.span.clone(),
                    text: crate::node::quote(to),
                });
            }
            SheetEdit::Remove { sheet_id, .. } => {
                let node = sheet(sheet_id)?;
                edits.push(Edit {
                    range: removal_range(text, node),
                    text: String::new(),
                });
            }
        }
    }
    if !added.is_empty() {
        edits.push(insertion(match root.child("sheet_instances") {
            Some(sheet_instances) => {
                let start = sheet_instances.span.start;
                match text[..start].rfind('\n') {
                    Some(nl) if text[nl + 1..start].chars().all(|c| c == ' ' || c == '\t') => (nl + 1, added),
                    _ => (start, format!("{}\n\t", added.trim_start())),
                }
            }
            None => before_close(text, root, &added),
        }));
    }
    edits.sort_by_key(|e| std::cmp::Reverse((e.range.start, e.range.end)));
    let mut out = text.to_owned();
    for edit in edits {
        out.replace_range(edit.range, &edit.text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use kicad_domain::plan::OperationPlan;

    use super::*;
    use crate::node::parse;
    use crate::sch::{empty_schematic, MIN_VERSION};
    use crate::sym::SymbolLibrary;

    const LIB: &str = r#"(kicad_symbol_lib (version 20251024)
	(symbol "R" (property "Reference" "R" (at 2.032 0 90) (effects (font (size 1.27 1.27)) (justify left)))
		(property "Value" "R" (at 0 0 90) (effects (font (size 1.27 1.27))))
		(property "Footprint" "" (at -1.778 0 90) (hide yes) (effects (font (size 1.27 1.27))))
		(symbol "R_0_1" (rectangle (start -1.016 -2.54) (end 1.016 2.54)))
		(symbol "R_1_1"
			(pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
			(pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2")))))"#;

    fn plan(operations: Vec<Operation>) -> OperationPlan {
        OperationPlan {
            circuit: "t".into(),
            operations,
            ..Default::default()
        }
    }

    fn defs() -> BTreeMap<LibraryId, Node> {
        let lib = SymbolLibrary::parse(LIB).unwrap();
        BTreeMap::from([(
            LibraryId::parse("Device:R").unwrap(),
            lib.embeddable("Device", "R").unwrap(),
        )])
    }

    fn place(reference: &str, position: Point, orientation: Orientation) -> Operation {
        Operation::PlaceSymbol {
            component_id: kicad_domain::LogicalId::new(reference.to_lowercase()).unwrap(),
            library_id: LibraryId::parse("Device:R").unwrap(),
            reference: reference.into(),
            value: "10k".into(),
            footprint: None,
            fields: BTreeMap::new(),
            position,
            orientation,
        }
    }

    fn mm_point(x: f64, y: f64) -> Point {
        Point::from_mm(x, y).unwrap()
    }

    #[test]
    fn a_shift_moves_every_place_and_nothing_else() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let drawn = add_plan(
            &doc,
            &plan(vec![
                place(
                    "R1",
                    mm_point(50.8, 63.5),
                    Orientation {
                        rotation_deg: 90,
                        ..Default::default()
                    },
                ),
                Operation::AddWire {
                    net: "A".into(),
                    start: mm_point(50.8, 59.69),
                    end: mm_point(50.8, 53.34),
                },
                Operation::AddLabel {
                    net: "A".into(),
                    position: mm_point(50.8, 53.34),
                    direction: Dir::Left,
                },
            ]),
            &defs(),
            "demo",
        )
        .unwrap();
        let before = Document::parse(drawn.clone()).unwrap();
        let mut shift = plan(vec![]);
        shift.shift = Some(mm_point(-12.7, 2.54));
        let out = add_plan(&before, &shift, &defs(), "demo").unwrap();
        let after = Document::parse(out).unwrap();

        // The library symbol inside the file keeps its own coordinates.
        assert_eq!(
            before.embedded("Device:R").unwrap().render(0),
            after.embedded("Device:R").unwrap().render(0)
        );
        let (was, now) = (before.design(), after.design());
        let by = mm_point(-12.7, 2.54);
        assert_eq!(now.symbols[0].position, was.symbols[0].position + by);
        assert_eq!(now.symbols[0].orientation, was.symbols[0].orientation);
        for (a, b) in was.symbols[0].fields.iter().zip(&now.symbols[0].fields) {
            assert_eq!(b.position, a.position + by, "{}", a.name);
        }
        assert_eq!(now.wires[0].start, was.wires[0].start + by);
        assert_eq!(now.wires[0].end, was.wires[0].end + by);
        assert_eq!(now.labels[0].position, was.labels[0].position + by);
        assert_eq!(now.labels[0].direction, was.labels[0].direction);
        // And back again gives the same file.
        shift.shift = Some(mm_point(12.7, -2.54));
        assert_eq!(add_plan(&after, &shift, &defs(), "demo").unwrap(), drawn);
    }

    #[test]
    fn a_dashed_coloured_box_reads_back_as_it_was_drawn() {
        use kicad_domain::schematic::{LineStyle, Rgba, Stroke};
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let stroke = Stroke {
            width: Nm(254_000),
            style: LineStyle::Dash,
            color: Rgba::parse("#1E88E5"),
        };
        let kind = ShapeKind::Rectangle {
            min: mm_point(25.4, 25.4),
            max: mm_point(50.8, 38.1),
        };
        let shape = Operation::AddShape {
            kind,
            stroke,
            filled: false,
        };
        let out = add_plan(&doc, &plan(vec![shape]), &defs(), "demo").unwrap();
        assert!(out.contains("(type dash)"), "{out}");
        let read = Document::parse(out).unwrap().design();
        assert_eq!(read.shapes[0].kind, kind);
        assert_eq!(read.shapes[0].stroke, stroke);
    }

    #[test]
    fn adds_a_symbol_wires_and_definitions_and_keeps_the_rest() {
        let original = empty_schematic(MIN_VERSION, "10.0");
        let doc = Document::parse(original.clone()).unwrap();
        let operations = vec![
            place("R1", mm_point(50.8, 63.5), Orientation::default()),
            Operation::AddWire {
                net: "A".into(),
                start: mm_point(50.8, 59.69),
                end: mm_point(50.8, 53.34),
            },
            Operation::AddLabel {
                net: "A".into(),
                position: mm_point(50.8, 53.34),
                direction: Dir::Left,
            },
            Operation::AddJunction {
                position: mm_point(50.8, 55.88),
            },
        ];
        let out = add_plan(&doc, &plan(operations), &defs(), "demo").unwrap();

        let reread = Document::parse(out.clone()).unwrap();
        assert!(reread.embedded("Device:R").is_some());
        let symbols = reread.symbols();
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].reference, "R1");
        assert_eq!(symbols[0].value, "10k");
        assert_eq!(symbols[0].pins.len(), 2);
        let root = parse(&out).unwrap();
        assert!(root.child("wire").is_some() && root.child("label").is_some() && root.child("junction").is_some());
        assert_eq!(reread.project_name(), Some("demo"));
        // Everything that was there is still there, in order.
        let head = original.find("(lib_symbols").unwrap();
        assert!(out.starts_with(&original[..head]));
        assert!(out.contains("(sheet_instances"));
        assert!(out.trim_end().ends_with("(embedded_fonts no)\n)"));
    }

    #[test]
    fn does_not_add_a_definition_the_file_already_has() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let first = add_plan(
            &doc,
            &plan(vec![place("R1", mm_point(0.0, 0.0), Orientation::default())]),
            &defs(),
            "p",
        )
        .unwrap();
        let doc = Document::parse(first).unwrap();
        let second = add_plan(
            &doc,
            &plan(vec![place("R2", mm_point(20.32, 0.0), Orientation::default())]),
            &defs(),
            "p",
        )
        .unwrap();
        let root = parse(&second).unwrap();
        assert_eq!(root.child("lib_symbols").unwrap().children("symbol").count(), 1);
        assert_eq!(root.children("symbol").count(), 2);
    }

    #[test]
    fn fields_follow_the_symbol_transform() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let rotated = Orientation {
            rotation_deg: 90,
            ..Orientation::default()
        };
        let out = add_plan(
            &doc,
            &plan(vec![place("R1", mm_point(100.0, 100.0), rotated)]),
            &defs(),
            "p",
        )
        .unwrap();
        let root = parse(&out).unwrap();
        let symbol = root.child("symbol").unwrap();
        let reference = symbol
            .children("property")
            .find(|p| p.arg_text(0) == Some("Reference"))
            .unwrap();
        // The library puts the reference 2.032 mm to the right of the origin; turned a quarter,
        // it sits 2.032 mm above it. The angle stays the library's (KiCad adds the rotation).
        let at = reference.child("at").unwrap();
        assert_eq!(
            (at.arg_f64(0), at.arg_f64(1), at.arg_f64(2)),
            (Some(100.0), Some(97.968), Some(90.0))
        );
        let footprint = symbol
            .children("property")
            .find(|p| p.arg_text(0) == Some("Footprint"))
            .unwrap();
        assert_eq!(footprint.child_text("hide"), Some("yes"));
    }

    #[test]
    fn fields_of_a_planned_part_are_written_hidden() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let mut op = place("R1", mm_point(100.0, 100.0), Orientation::default());
        if let Operation::PlaceSymbol { fields, .. } = &mut op {
            fields.insert("MPN".into(), "RC0603FR-0710KL".into());
            fields.insert("Datasheet".into(), "https://example.test/r.pdf".into());
        }
        let out = add_plan(&doc, &plan(vec![op]), &defs(), "p").unwrap();
        let root = parse(&out).unwrap();
        let symbol = root.child("symbol").unwrap();
        let prop = |name: &str| {
            symbol
                .children("property")
                .find(|p| p.arg_text(0) == Some(name))
                .unwrap_or_else(|| panic!("no {name} property in {out}"))
        };
        assert_eq!(prop("MPN").arg_text(1), Some("RC0603FR-0710KL"));
        assert_eq!(prop("MPN").child_text("hide"), Some("yes"));
        assert_eq!(prop("Datasheet").arg_text(1), Some("https://example.test/r.pdf"));
    }

    #[test]
    fn a_no_connect_flag_is_added_and_removed() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let added = add_plan(
            &doc,
            &plan(vec![Operation::AddNoConnect {
                position: mm_point(12.7, 25.4),
            }]),
            &defs(),
            "p",
        )
        .unwrap();
        let after = Document::parse(added.clone()).unwrap();
        let flags = after.design().no_connects;
        assert_eq!(flags.len(), 1, "{added}");
        assert_eq!(flags[0].position, mm_point(12.7, 25.4));
        let removal = OperationPlan {
            circuit: "t".into(),
            removals: vec![kicad_domain::plan::Removal {
                kind: RemovedKind::NoConnect,
                id: flags[0].id.clone(),
                description: String::new(),
            }],
            ..Default::default()
        };
        let removed = add_plan(&after, &removal, &defs(), "p").unwrap();
        assert!(Document::parse(removed).unwrap().design().no_connects.is_empty());
    }

    #[test]
    fn mirroring_both_ways_is_a_half_turn() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let both = Orientation {
            rotation_deg: 0,
            mirror_x: true,
            mirror_y: true,
        };
        let out = add_plan(&doc, &plan(vec![place("R1", mm_point(0.0, 0.0), both)]), &defs(), "p").unwrap();
        let symbol = Document::parse(out).unwrap().symbols().remove(0);
        assert_eq!(symbol.orientation.rotation_deg, 180);
        assert!(!symbol.orientation.mirror_x && !symbol.orientation.mirror_y);
    }

    fn built_with_a_resistor_and_a_wire() -> String {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let operations = vec![
            place("R1", mm_point(50.8, 63.5), Orientation::default()),
            Operation::AddWire {
                net: "A".into(),
                start: mm_point(50.8, 59.69),
                end: mm_point(50.8, 53.34),
            },
        ];
        add_plan(&doc, &plan(operations), &defs(), "p").unwrap()
    }

    fn move_plan(doc: &Document, to: Point, orientation: Orientation, remove_wires: bool) -> OperationPlan {
        let symbol = doc.symbols().remove(0);
        let design = doc.design();
        OperationPlan {
            moves: vec![SymbolMove {
                id: symbol.uuid,
                reference: symbol.reference,
                from: symbol.position,
                from_orientation: symbol.orientation,
                to,
                orientation,
            }],
            removals: if remove_wires {
                design
                    .wires
                    .iter()
                    .map(|w| kicad_domain::plan::Removal {
                        kind: RemovedKind::Wire,
                        id: w.id.clone(),
                        description: String::new(),
                    })
                    .collect()
            } else {
                vec![]
            },
            ..plan(vec![])
        }
    }

    fn field(root: &Node, name: &str) -> (f64, f64, f64) {
        let at = root
            .child("symbol")
            .unwrap()
            .children("property")
            .find(|p| p.arg_text(0) == Some(name))
            .unwrap()
            .child("at")
            .unwrap();
        (at.arg_f64(0).unwrap(), at.arg_f64(1).unwrap(), at.arg_f64(2).unwrap())
    }

    #[test]
    fn moving_a_symbol_carries_its_fields_and_leaves_the_rest_alone() {
        let before = built_with_a_resistor_and_a_wire();
        let doc = Document::parse(before.clone()).unwrap();
        let turned = Orientation {
            rotation_deg: 90,
            ..Orientation::default()
        };
        let after = add_plan(
            &doc,
            &move_plan(&doc, mm_point(100.0, 100.0), turned, true),
            &BTreeMap::new(),
            "p",
        )
        .unwrap();
        let moved = Document::parse(after.clone()).unwrap();
        let symbol = moved.symbols().remove(0);
        assert_eq!((symbol.position, symbol.orientation), (mm_point(100.0, 100.0), turned));
        assert_eq!(symbol.pins.len(), 2, "pins and their ids stay");
        assert_eq!(moved.design().wires.len(), 0, "the wire is gone");
        // The reference sat 2.032 mm to the right of the symbol; turned a quarter it is above it.
        let root = parse(&after).unwrap();
        assert_eq!(field(&root, "Reference"), (100.0, 97.968, 90.0));
        // Everything else is as it was: the library, the uuid, the instance data.
        let strip = |t: &str| {
            t.lines()
                .filter(|l| l.contains("uuid") || l.contains("lib_symbols"))
                .count()
        };
        assert_eq!(strip(&before) - 1, strip(&after), "only the wire's uuid line is gone");
        assert!(after.contains("(lib_id \"Device:R\")"));
    }

    #[test]
    fn mirroring_is_added_and_removed_again() {
        let doc = Document::parse(built_with_a_resistor_and_a_wire()).unwrap();
        let mirrored = Orientation {
            mirror_y: true,
            ..Orientation::default()
        };
        let once = add_plan(
            &doc,
            &move_plan(&doc, mm_point(20.0, 20.0), mirrored, false),
            &BTreeMap::new(),
            "p",
        )
        .unwrap();
        let doc2 = Document::parse(once.clone()).unwrap();
        assert!(once.contains("(mirror y)"));
        assert_eq!(doc2.symbols()[0].orientation, mirrored);
        // Mirrored left to right, the reference moves from the right of the symbol to its left.
        assert_eq!(field(&parse(&once).unwrap(), "Reference").0, 17.968);

        let back = add_plan(
            &doc2,
            &move_plan(&doc2, mm_point(20.0, 20.0), Orientation::default(), false),
            &BTreeMap::new(),
            "p",
        )
        .unwrap();
        assert!(!back.contains("(mirror"));
        assert_eq!(field(&parse(&back).unwrap(), "Reference"), (22.032, 20.0, 90.0));
    }

    #[test]
    fn items_that_are_not_in_the_file_are_reported() {
        let doc = Document::parse(built_with_a_resistor_and_a_wire()).unwrap();
        let mut p = move_plan(&doc, mm_point(0.0, 0.0), Orientation::default(), false);
        p.removals.push(kicad_domain::plan::Removal {
            kind: RemovedKind::Junction,
            id: "nope".into(),
            description: String::new(),
        });
        assert_eq!(
            add_plan(&doc, &p, &BTreeMap::new(), "p"),
            Err(EmitError::ItemNotFound("junction", "nope".into()))
        );
    }

    #[test]
    fn a_property_can_be_changed_alone() {
        let before = built_with_a_resistor_and_a_wire();
        let doc = Document::parse(before.clone()).unwrap();
        let id = doc.symbols()[0].uuid.clone();
        let after = set_property(&doc, &id, "Value", "4k7 \"1%\"").unwrap();
        assert_eq!(Document::parse(after.clone()).unwrap().symbols()[0].value, "4k7 \"1%\"");
        // Only that text differs.
        let (a, b): (Vec<_>, Vec<_>) = (before.lines().collect(), after.lines().collect());
        assert_eq!(a.len(), b.len());
        assert_eq!(a.iter().zip(&b).filter(|(x, y)| x != y).count(), 1);
        assert_eq!(
            set_property(&doc, &id, "Nope", "x"),
            Err(EmitError::ItemNotFound("property", "Nope".into()))
        );
    }

    #[test]
    fn an_empty_plan_changes_nothing() {
        let original = empty_schematic(MIN_VERSION, "10.0");
        let doc = Document::parse(original.clone()).unwrap();
        assert_eq!(add_plan(&doc, &plan(vec![]), &BTreeMap::new(), "p").unwrap(), original);
    }

    #[test]
    fn a_missing_definition_is_an_error() {
        let doc = Document::parse(empty_schematic(MIN_VERSION, "10.0")).unwrap();
        let result = add_plan(
            &doc,
            &plan(vec![place("R1", mm_point(0.0, 0.0), Orientation::default())]),
            &BTreeMap::new(),
            "p",
        );
        assert_eq!(result, Err(EmitError::MissingDefinition("Device:R".into())));
    }
}
