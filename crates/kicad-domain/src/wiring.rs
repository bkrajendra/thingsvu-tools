// SPDX-License-Identifier: GPL-3.0-or-later
//! Drawing single wires and power symbols on an existing sheet (Phase 27.1).
//!
//! A wire goes from a pin (by reference and pin number or name) or a point to another, through the
//! points the person gives, or along a free path the planner finds. A wire connects whatever it
//! touches, so the plan works out every net the new wires reach: two nets with names are only
//! joined when both are named in the request, and a wire that would touch something on the way is
//! refused. Junctions are added where the drawing needs them.

use std::collections::{BTreeMap, BTreeSet};

use crate::edits::expected_from;
use crate::geometry::{Dir, Nm, Point, Rect, GRID};
use crate::ids::LibraryId;
use crate::layout::{is_ground_name, on_segment, power_symbol, rotation_towards};
use crate::plan::{error, ExpectedNet, LibrarySymbol, Operation, OperationPlan, Removal, RemovedKind, MAX_OPERATIONS};
use crate::schematic::{NetInfo, SchematicDesign};
use crate::validation::{has_errors, Finding, Severity};

/// Where a wire ends or a power symbol goes.
#[derive(Debug, Clone, PartialEq)]
pub enum WireEnd {
    /// A part's pin, by number or by name. On a sheet symbol, the reference is the sheet's name.
    Pin { reference: String, pin: String },
    /// A point of the sheet, brought to the grid.
    Point(Point),
}

#[derive(Debug, Clone)]
pub struct WireAdd {
    pub from: WireEnd,
    /// The corners in between; none lets the planner find a path.
    pub via: Vec<Point>,
    pub to: WireEnd,
}

#[derive(Debug, Clone)]
pub struct PowerAdd {
    /// The net, which is also the name of the symbol in KiCad's `power` library.
    pub net: String,
    pub at: WireEnd,
    /// The way the symbol points from its pin; by default ground down and supplies up.
    pub direction: Option<Dir>,
}

#[derive(Debug, Clone, Default)]
pub struct WireRequest {
    pub wires: Vec<WireAdd>,
    pub power: Vec<PowerAdd>,
    /// Nets with names that may be joined to each other.
    pub join: Vec<String>,
    /// References used on other sheets, which new power symbols must not take.
    pub taken: BTreeSet<String>,
}

/// Something at a point of the sheet that a wire connects to.
#[derive(Debug, Clone)]
struct Contact {
    at: Point,
    /// `U1.3`, or how else to call it in a message.
    label: String,
    /// The net KiCad reports for it (an index into the nets).
    net: Option<usize>,
    /// The name it gives the net: a label's text or a power symbol's value.
    name: Option<String>,
    /// A real part's pin, as the expected nets list it.
    pin: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct Wire {
    a: Point,
    b: Point,
    new: bool,
}

struct Board<'a> {
    nets: &'a [NetInfo],
    contacts: Vec<Contact>,
    wires: Vec<Wire>,
    junctions: Vec<Point>,
    bodies: Vec<(String, Rect)>,
}

/// What one connected piece of the drawing is made of.
#[derive(Debug, Clone, Default)]
struct Piece {
    nets: BTreeSet<usize>,
    names: BTreeSet<String>,
    pins: BTreeSet<String>,
    new: bool,
}

fn bare(net: &NetInfo) -> &str {
    net.name.trim_start_matches('/')
}

/// A name KiCad made up: joining such a net with another loses nothing.
fn made_up(name: &str) -> bool {
    name.starts_with("Net-(") || name.starts_with("unconnected-(")
}

fn mm(p: Point) -> String {
    format!("({:.2}, {:.2})", p.x.to_mm(), p.y.to_mm())
}

impl Board<'_> {
    fn joined(&self, w: Wire, v: Wire) -> bool {
        on_segment(w.a, v.a, v.b)
            || on_segment(w.b, v.a, v.b)
            || on_segment(v.a, w.a, w.b)
            || on_segment(v.b, w.a, w.b)
            || self
                .junctions
                .iter()
                .any(|&j| on_segment(j, w.a, w.b) && on_segment(j, v.a, v.b))
    }

    /// Every connected piece, and the piece each wire and each contact is in.
    fn pieces(&self) -> (Vec<Piece>, Vec<usize>, Vec<usize>) {
        let (w, c) = (self.wires.len(), self.contacts.len());
        let mut parent: Vec<usize> = (0..w + c).collect();
        fn find(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        let mut join = |a: usize, b: usize| {
            let (a, b) = (find(&mut parent, a), find(&mut parent, b));
            parent[a] = b;
        };
        for i in 0..w {
            for j in i + 1..w {
                if self.joined(self.wires[i], self.wires[j]) {
                    join(i, j);
                }
            }
            for (k, contact) in self.contacts.iter().enumerate() {
                if on_segment(contact.at, self.wires[i].a, self.wires[i].b) {
                    join(i, w + k);
                }
            }
        }
        let mut at: BTreeMap<(i64, i64), usize> = BTreeMap::new();
        for (k, contact) in self.contacts.iter().enumerate() {
            let first = *at.entry((contact.at.x.0, contact.at.y.0)).or_insert(k);
            join(w + first, w + k);
        }
        let mut index: BTreeMap<usize, usize> = BTreeMap::new();
        let mut pieces: Vec<Piece> = Vec::new();
        let mut of = Vec::with_capacity(w + c);
        for i in 0..w + c {
            let root = find(&mut parent, i);
            let p = *index.entry(root).or_insert_with(|| {
                pieces.push(Piece::default());
                pieces.len() - 1
            });
            of.push(p);
            if i < w {
                pieces[p].new |= self.wires[i].new;
            } else {
                let contact = &self.contacts[i - w];
                pieces[p].nets.extend(contact.net);
                pieces[p].names.extend(contact.name.clone());
                pieces[p].pins.extend(contact.pin.clone());
            }
        }
        let contacts = of.split_off(w);
        (pieces, of, contacts)
    }

    /// The names of a piece that somebody gave it.
    fn given_names(&self, piece: &Piece) -> BTreeSet<String> {
        let mut names = piece.names.clone();
        for &n in &piece.nets {
            let name = bare(&self.nets[n]);
            // A label on the piece can say the same net's name in another way (a net of two names).
            if !made_up(name) && piece.names.is_empty() {
                names.insert(name.to_owned());
            }
        }
        for name in &piece.names {
            // Two labels on one net today are one net already.
            if let Some(&n) = piece.nets.iter().find(|&&n| bare(&self.nets[n]) == name) {
                names.retain(|x| x == name || !self.same_net(n, x));
            }
        }
        names
    }

    /// Is `name` a second name of net `n` in the drawing as it is?
    fn same_net(&self, n: usize, name: &str) -> bool {
        self.contacts
            .iter()
            .any(|c| c.name.as_deref() == Some(name) && c.net == Some(n))
    }

    /// The pieces a path touches: at its two ends, and on the way.
    fn touched(
        &self,
        path: &[Point],
        pieces: &(Vec<Piece>, Vec<usize>, Vec<usize>),
    ) -> (BTreeSet<usize>, BTreeSet<usize>) {
        let (_, wire_piece, contact_piece) = pieces;
        let ends = [path[0], path[path.len() - 1]];
        let (mut at_ends, mut between) = (BTreeSet::new(), BTreeSet::new());
        for (contact, &p) in self.contacts.iter().zip(contact_piece) {
            if ends.contains(&contact.at) {
                at_ends.insert(p);
            } else if path.windows(2).any(|s| on_segment(contact.at, s[0], s[1])) {
                between.insert(p);
            }
        }
        for (wire, &p) in self.wires.iter().zip(wire_piece) {
            if ends.iter().any(|&e| on_segment(e, wire.a, wire.b)) {
                at_ends.insert(p);
            } else if path.windows(2).any(|s| {
                self.joined(
                    *wire,
                    Wire {
                        a: s[0],
                        b: s[1],
                        new: true,
                    },
                )
            }) {
                between.insert(p);
            }
        }
        let between = between.difference(&at_ends).copied().collect();
        (at_ends, between)
    }

    /// Parts whose body the path runs through.
    fn crossed(&self, path: &[Point]) -> Vec<String> {
        self.bodies
            .iter()
            .filter(|(_, body)| path.windows(2).any(|s| body.crossed_by(s[0], s[1])))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether a piece is only a name put down where nothing is yet: a wire drawn over it takes the
    /// name, unless the wire has another one.
    fn waiting_name(&self, piece: &Piece, names: &BTreeSet<String>) -> bool {
        piece.nets.is_empty() && piece.pins.is_empty() && piece.names.len() == 1 && names.is_empty()
    }

    /// What a path touches on the way that is not on a net of its ends.
    fn strangers(&self, path: &[Point]) -> Vec<String> {
        let pieces = self.pieces();
        let (at_ends, between) = self.touched(path, &pieces);
        let nets: BTreeSet<usize> = at_ends.iter().flat_map(|&p| pieces.0[p].nets.iter().copied()).collect();
        let names: BTreeSet<String> = at_ends.iter().flat_map(|&p| self.given_names(&pieces.0[p])).collect();
        between
            .into_iter()
            .map(|p| &pieces.0[p])
            .filter(|p| {
                p.nets.is_disjoint(&nets) && self.given_names(p).is_disjoint(&names) && !self.waiting_name(p, &names)
            })
            .map(|p| {
                self.given_names(p)
                    .into_iter()
                    .next()
                    .or_else(|| p.pins.iter().next().cloned())
                    .unwrap_or_else(|| "a wire".into())
            })
            .collect()
    }

    fn simple(points: Vec<Point>) -> Vec<Point> {
        let mut out: Vec<Point> = Vec::new();
        for p in points {
            if out.last() == Some(&p) {
                continue;
            }
            if let [.., a, b] = out[..] {
                if (a.x == b.x && b.x == p.x && on_segment(b, a, p))
                    || (a.y == b.y && b.y == p.y && on_segment(b, a, p))
                {
                    out.pop();
                }
            }
            out.push(p);
        }
        out
    }

    /// The shortest free path with the fewest corners, leaving pins the way they face.
    fn find_path(&self, a: Point, a_out: Option<Dir>, b: Point, b_out: Option<Dir>) -> Option<Vec<Point>> {
        const REACH: i64 = 12;
        let leave = |p: Point, out: Option<Dir>| -> Vec<Point> {
            match out {
                Some(d) => std::iter::once(p)
                    .chain((1..=4).map(|k| p + d.step(Nm(k * GRID.0))))
                    .collect(),
                None => vec![p],
            }
        };
        let mut paths: Vec<Vec<Point>> = Vec::new();
        for s in leave(a, a_out) {
            for e in leave(b, b_out) {
                let mut add = |middle: Vec<Point>| {
                    let mut path = vec![a, s];
                    path.extend(middle);
                    path.extend([e, b]);
                    let path = Self::simple(path);
                    if path.len() > 1 && path.windows(2).all(|w| w[0].x == w[1].x || w[0].y == w[1].y) {
                        paths.push(path);
                    }
                };
                add(vec![]);
                add(vec![Point::new(e.x, s.y)]);
                add(vec![Point::new(s.x, e.y)]);
                // Three legs, with the middle one anywhere between the ends or a little beyond.
                let steps = |p: Nm, q: Nm| {
                    let (lo, hi) = (p.min(q).0 / GRID.0 - REACH, p.max(q).0 / GRID.0 + REACH);
                    let every = ((hi - lo) / 48).max(1);
                    (lo..=hi)
                        .step_by(every as usize)
                        .map(|k| Nm(k * GRID.0))
                        .collect::<Vec<_>>()
                };
                for x in steps(s.x, e.x) {
                    add(vec![Point::new(x, s.y), Point::new(x, e.y)]);
                }
                for y in steps(s.y, e.y) {
                    add(vec![Point::new(s.x, y), Point::new(e.x, y)]);
                }
            }
        }
        let wrong_way = |from: Point, to: Point, out: Option<Dir>| {
            out.is_some_and(|d| {
                let step = d.step(GRID);
                (to.x.0 - from.x.0).signum() != step.x.0.signum() || (to.y.0 - from.y.0).signum() != step.y.0.signum()
            })
        };
        let cost = |p: &Vec<Point>| {
            let length: i64 = p
                .windows(2)
                .map(|w| (w[0].x.0 - w[1].x.0).abs() + (w[0].y.0 - w[1].y.0).abs())
                .sum();
            let turned =
                i64::from(wrong_way(p[0], p[1], a_out)) + i64::from(wrong_way(p[p.len() - 1], p[p.len() - 2], b_out));
            length / GRID.0 + 3 * (p.len() as i64 - 2) + 20 * turned
        };
        paths.sort_by_cached_key(|p| (cost(p), p.iter().map(|q| (q.x.0, q.y.0)).collect::<Vec<_>>()));
        paths.dedup();
        let pieces = self.pieces();
        let own: BTreeSet<usize> = {
            let (ends, _) = self.touched(&[a, b], &pieces);
            // Only what is at the two ends themselves, whatever lies between them.
            ends
        };
        let nets: BTreeSet<usize> = own.iter().flat_map(|&p| pieces.0[p].nets.iter().copied()).collect();
        let names: BTreeSet<String> = own.iter().flat_map(|&p| self.given_names(&pieces.0[p])).collect();
        paths.into_iter().find(|path| {
            self.crossed(path).is_empty()
                && self.touched(path, &pieces).1.iter().all(|&p| {
                    let piece = &pieces.0[p];
                    !piece.nets.is_disjoint(&nets)
                        || !self.given_names(piece).is_disjoint(&names)
                        // Straight from end to end only: a detour is not to pick up a name.
                        || (path.len() == 2 && self.waiting_name(piece, &names))
                })
        })
    }

    /// Where three or more connections meet, or something ends inside a wire, and no dot is there.
    fn missing_junctions(&self) -> Vec<Point> {
        let mut points: BTreeSet<(i64, i64)> = BTreeSet::new();
        for w in self.wires.iter().filter(|w| w.new) {
            points.extend([(w.a.x.0, w.a.y.0), (w.b.x.0, w.b.y.0)]);
            for v in &self.wires {
                points.extend(
                    [v.a, v.b]
                        .into_iter()
                        .filter(|&p| on_segment(p, w.a, w.b))
                        .map(|p| (p.x.0, p.y.0)),
                );
            }
        }
        for c in self
            .contacts
            .iter()
            .filter(|c| c.name.is_none() || c.label.starts_with('#'))
        {
            if self.wires.iter().any(|w| w.new && on_segment(c.at, w.a, w.b)) {
                points.insert((c.at.x.0, c.at.y.0));
            }
        }
        points
            .into_iter()
            .map(|(x, y)| Point::new(Nm(x), Nm(y)))
            .filter(|&p| {
                let ends = self.wires.iter().filter(|w| w.a == p || w.b == p).count();
                let through = self
                    .wires
                    .iter()
                    .filter(|w| w.a != p && w.b != p && on_segment(p, w.a, w.b))
                    .count();
                let pin = self
                    .contacts
                    .iter()
                    .any(|c| c.at == p && (c.name.is_none() || c.label.starts_with('#')));
                ends + 2 * through + usize::from(pin) >= 3 && !self.junctions.contains(&p)
            })
            .collect()
    }
}

/// Plans the wires and power symbols of `request`. `nets` are the sheet's nets, by the names its
/// labels use.
pub fn plan_wires(
    design: &SchematicDesign,
    nets: &[NetInfo],
    library: &BTreeMap<LibraryId, LibrarySymbol>,
    request: &WireRequest,
) -> OperationPlan {
    let mut plan = OperationPlan {
        circuit: "wires".into(),
        ..Default::default()
    };
    let mut findings: Vec<Finding> = Vec::new();
    let warn = |code: &'static str, message: String, objects: Vec<String>| Finding {
        severity: Severity::Warning,
        code,
        message,
        objects,
    };

    // The sheet as a board of contacts and wires.
    let net_of: BTreeMap<(&str, &str), usize> = nets
        .iter()
        .enumerate()
        .flat_map(|(i, n)| n.pins.iter().map(move |p| ((p.reference.as_str(), p.pin.as_str()), i)))
        .collect();
    let mut board = Board {
        nets,
        contacts: Vec::new(),
        wires: design
            .wires
            .iter()
            .map(|w| Wire {
                a: w.start,
                b: w.end,
                new: false,
            })
            .collect(),
        junctions: design.junctions.iter().map(|j| j.position).collect(),
        bodies: Vec::new(),
    };
    /// A pin somebody can name.
    struct Pin {
        reference: String,
        number: String,
        name: String,
        at: Point,
        out: Dir,
    }
    let mut pins: Vec<Pin> = Vec::new();
    for s in &design.symbols {
        let Some(def) = LibraryId::parse(&s.library_id).ok().and_then(|id| library.get(&id)) else {
            continue;
        };
        if let Some(body) = def.body {
            board.bodies.push((
                s.reference.clone(),
                body.transformed(s.orientation).translate(s.position),
            ));
        }
        let hidden = s.reference.starts_with('#');
        for pin in def.pins.iter().filter(|p| p.unit == 0 || p.unit == s.unit) {
            let Some(local) = s.orientation.apply(pin.local) else {
                continue;
            };
            let at = s.position + local;
            let id = format!("{}.{}", s.reference, pin.number);
            board.contacts.push(Contact {
                at,
                net: net_of.get(&(s.reference.as_str(), pin.number.as_str())).copied(),
                name: s.reference.starts_with("#PWR").then(|| s.value.clone()),
                pin: (!hidden).then(|| id.clone()),
                label: id,
            });
            pins.push(Pin {
                reference: s.reference.clone(),
                number: pin.number.clone(),
                name: pin.name.clone(),
                at,
                out: pin.outward.transformed(s.orientation),
            });
        }
    }
    for (text, at) in design
        .labels
        .iter()
        .map(|l| (&l.text, l.position))
        .chain(design.global_labels.iter().map(|l| (&l.text, l.position)))
        .chain(design.hier_labels.iter().map(|l| (&l.text, l.position)))
    {
        board.contacts.push(Contact {
            at,
            label: format!("label {text}"),
            net: None,
            name: Some(text.clone()),
            pin: None,
        });
    }
    for sheet in &design.sheets {
        board.bodies.push((
            format!("sheet {}", sheet.name),
            Rect {
                min: sheet.position,
                max: sheet.position + sheet.size,
            },
        ));
        for pin in &sheet.pins {
            let inner = format!("/{}/{}", sheet.name, pin.name);
            board.contacts.push(Contact {
                at: pin.position,
                label: format!("{}.{}", sheet.name, pin.name),
                net: nets.iter().position(|n| n.name == inner),
                name: None,
                pin: None,
            });
            pins.push(Pin {
                reference: sheet.name.clone(),
                number: pin.name.clone(),
                name: pin.name.clone(),
                at: pin.position,
                out: match pin.side {
                    crate::schematic::SheetSide::Left => Dir::Left,
                    crate::schematic::SheetSide::Right => Dir::Right,
                    crate::schematic::SheetSide::Top => Dir::Up,
                    crate::schematic::SheetSide::Bottom => Dir::Down,
                },
            });
        }
    }
    // A label's net is the one of its piece, so that a net's other names are known.
    {
        let (pieces, _, of_contact) = board.pieces();
        for (c, p) in board.contacts.iter_mut().zip(of_contact) {
            if c.net.is_none() && c.name.is_some() {
                c.net = pieces[p].nets.iter().next().copied();
            }
        }
    }

    let locate = |end: &WireEnd, findings: &mut Vec<Finding>| -> Option<(Point, Option<Dir>)> {
        match end {
            WireEnd::Point(p) => {
                // A pin off the grid can still be named by its place.
                let exact = pins.iter().find(|q| q.at == *p);
                let at = exact.map_or_else(|| p.snap(GRID), |q| q.at);
                Some((at, pins.iter().find(|q| q.at == at).map(|q| q.out)))
            }
            WireEnd::Pin { reference, pin } => {
                let own: Vec<&Pin> = pins.iter().filter(|p| p.reference == *reference).collect();
                let mut found: Vec<&&Pin> = own.iter().filter(|p| p.number == *pin).collect();
                if found.is_empty() {
                    found = own.iter().filter(|p| p.name.eq_ignore_ascii_case(pin)).collect();
                }
                match found[..] {
                    [] => {
                        let known: Vec<String> = own
                            .iter()
                            .take(40)
                            .map(|p| {
                                if p.name.is_empty() || p.name == "~" || p.name == p.number {
                                    p.number.clone()
                                } else {
                                    format!("{} ({})", p.number, p.name)
                                }
                            })
                            .collect();
                        findings.push(error(
                            "WIRE_UNKNOWN_PIN",
                            if known.is_empty() {
                                format!("there is no part {reference} on this sheet")
                            } else {
                                format!("{reference} has no pin {pin}; it has {}", known.join(", "))
                            },
                            vec![format!("{reference}.{pin}")],
                        ));
                        None
                    }
                    [first, ref rest @ ..] if rest.iter().all(|p| p.at == first.at) => {
                        Some((first.at, Some(first.out)))
                    }
                    _ => {
                        findings.push(error(
                            "WIRE_AMBIGUOUS_PIN",
                            format!(
                                "{reference} has several pins called {pin}; name one by number: {}",
                                found.iter().map(|p| p.number.as_str()).collect::<Vec<_>>().join(", ")
                            ),
                            vec![format!("{reference}.{pin}")],
                        ));
                        None
                    }
                }
            }
        }
    };

    // Power symbols first, so that a wire can end on one.
    let mut taken: BTreeSet<String> = design.symbols.iter().map(|s| s.reference.clone()).collect();
    taken.extend(request.taken.iter().cloned());
    let mut new_points: Vec<Point> = Vec::new();
    for p in &request.power {
        let Some((at, out)) = locate(&p.at, &mut findings) else {
            continue;
        };
        let Some(symbol) = power_symbol(library, &p.net) else {
            findings.push(error(
                "POWER_SYMBOL_UNKNOWN",
                format!(
                    "KiCad's power library has no symbol {}; name the net with sch_label_plan instead",
                    p.net
                ),
                vec![p.net.clone()],
            ));
            continue;
        };
        if board
            .contacts
            .iter()
            .any(|c| c.at == at && c.name.as_deref() == Some(p.net.as_str()))
        {
            findings.push(warn(
                "POWER_SYMBOL_ALREADY_THERE",
                format!("{} already names the net at {}", p.net, mm(at)),
                vec![p.net.clone()],
            ));
            continue;
        }
        let facing = p.direction.unwrap_or(match out {
            Some(d @ (Dir::Up | Dir::Down)) => d,
            _ if is_ground_name(&p.net) => Dir::Down,
            _ => Dir::Up,
        });
        let pin = &symbol.pins[0];
        let orientation = rotation_towards(pin.outward.opposite(), facing);
        let position = at - orientation.apply(pin.local).unwrap_or(pin.local);
        let reference = (1..)
            .map(|k| format!("{}{k:02}", symbol.reference_prefix))
            .find(|r| !taken.contains(r))
            .expect("unbounded");
        taken.insert(reference.clone());
        if let Some(body) = symbol.body {
            board
                .bodies
                .push((reference.clone(), body.transformed(orientation).translate(position)));
        }
        board.contacts.push(Contact {
            at,
            label: format!("{reference}.1"),
            net: None,
            name: Some(p.net.clone()),
            pin: None,
        });
        new_points.push(at);
        plan.operations.push(Operation::PlacePowerSymbol {
            net: p.net.clone(),
            library_id: symbol.library_id.clone(),
            reference,
            position,
            orientation,
        });
    }

    // Ends given in this request count as connected to each other whatever their order.
    /// A place on the sheet, and the way a pin there faces.
    type Place = (Point, Option<Dir>);
    let ends: Vec<Option<(Place, Place)>> = request
        .wires
        .iter()
        .map(|w| {
            let (a, b) = (locate(&w.from, &mut findings), locate(&w.to, &mut findings));
            a.zip(b)
        })
        .collect();
    for (n, (wire, ends)) in request.wires.iter().zip(&ends).enumerate() {
        let Some(((a, a_out), (b, b_out))) = *ends else {
            continue;
        };
        let what = format!("wire {} from {} to {}", n + 1, mm(a), mm(b));
        if a == b && wire.via.is_empty() {
            findings.push(error("WIRE_EMPTY", format!("{what} has no length"), vec![]));
            continue;
        }
        // Two places in line are a wire between them, whichever way a pin there faces.
        let line = [a, b];
        let drawn_line = matches!((&wire.from, &wire.to), (WireEnd::Point(_), WireEnd::Point(_)))
            && (a.x == b.x || a.y == b.y)
            && board.crossed(&line).is_empty()
            && board.strangers(&line).is_empty();
        let path = if wire.via.is_empty() && drawn_line {
            line.to_vec()
        } else if wire.via.is_empty() {
            match board.find_path(a, a_out, b, b_out) {
                Some(p) => p,
                None => {
                    findings.push(error(
                        "WIRE_NO_PATH",
                        format!(
                            "{what}: no free path with up to four corners; give the corners (via), or join the pins with labels"
                        ),
                        vec![],
                    ));
                    continue;
                }
            }
        } else {
            let mut path = vec![a];
            for next in wire.via.iter().map(|p| p.snap(GRID)).chain([b]) {
                let last = path[path.len() - 1];
                if last.x != next.x && last.y != next.y {
                    // A leg that is not straight gets one corner, on the side that is free.
                    let corners = [Point::new(next.x, last.y), Point::new(last.x, next.y)];
                    let free = corners.iter().find(|&&c| {
                        let leg = [last, c, next];
                        board.crossed(&leg).is_empty() && board.strangers(&leg).is_empty()
                    });
                    path.push(*free.unwrap_or(&corners[0]));
                }
                path.push(next);
            }
            Board::simple(path)
        };
        let strangers = board.strangers(&path);
        let not_named: Vec<String> = strangers.into_iter().filter(|s| !request.join.contains(s)).collect();
        if !not_named.is_empty() {
            findings.push(error(
                "WIRE_TOUCHES_OTHER_NET",
                format!(
                    "{what} would touch {} on the way, which joins them; route it elsewhere (via)",
                    not_named.join(", ")
                ),
                not_named,
            ));
            continue;
        }
        for part in board.crossed(&path) {
            findings.push(warn(
                "WIRE_THROUGH_PART",
                format!("{what} runs through {part}"),
                vec![part.clone()],
            ));
        }
        for s in path.windows(2) {
            let same = board
                .wires
                .iter()
                .any(|w| on_segment(s[0], w.a, w.b) && on_segment(s[1], w.a, w.b));
            if same {
                continue;
            }
            board.wires.push(Wire {
                a: s[0],
                b: s[1],
                new: true,
            });
        }
        new_points.extend([a, b]);
    }

    // What the new drawing joins, piece by piece.
    let (pieces, wire_piece, contact_piece) = board.pieces();
    let mut expected = expected_from(nets);
    let mut changed: BTreeSet<usize> = wire_piece
        .iter()
        .zip(&board.wires)
        .filter(|(_, w)| w.new)
        .map(|(&p, _)| p)
        .collect();
    changed.extend(
        board
            .contacts
            .iter()
            .zip(&contact_piece)
            .filter(|(c, _)| new_points.contains(&c.at))
            .map(|(_, &p)| p),
    );
    for &p in &changed {
        let piece = &pieces[p];
        let given = board.given_names(piece);
        if given.len() > 1 {
            let missing: Vec<String> = given.iter().filter(|n| !request.join.contains(n)).cloned().collect();
            let all = given.iter().cloned().collect::<Vec<_>>().join(", ");
            if missing.is_empty() {
                findings.push(warn(
                    "WIRE_JOINS_NETS",
                    format!("{all} become one net"),
                    given.iter().cloned().collect(),
                ));
            } else {
                findings.push(error(
                    "WIRE_WOULD_JOIN_NETS",
                    format!("the new wires would join {all}; name them all in join to do that on purpose"),
                    given.iter().cloned().collect(),
                ));
                continue;
            }
        }
        // The pins of every net the piece reaches, here and through its names, become one net.
        let mut pins = piece.pins.clone();
        let old: BTreeSet<&str> = piece.nets.iter().map(|&n| bare(&nets[n])).collect();
        let (mut merged, mut rest) = (Vec::new(), Vec::new());
        for e in expected {
            if !e.pins.is_disjoint(&pins) || given.contains(&e.name) || old.contains(e.name.as_str()) {
                merged.push(e);
            } else {
                rest.push(e);
            }
        }
        for e in &merged {
            pins.extend(e.pins.iter().cloned());
        }
        expected = rest;
        if pins.is_empty() {
            continue;
        }
        let known = given.iter().next().filter(|_| given.len() == 1);
        let powered = known.is_some_and(|n| {
            board
                .contacts
                .iter()
                .any(|c| c.label.starts_with('#') && c.name.as_ref() == Some(n))
        });
        let kept = known.is_some_and(|n| merged.iter().any(|e| e.name == *n));
        expected.push(ExpectedNet {
            name: known
                .cloned()
                .or_else(|| merged.first().map(|e| e.name.clone()))
                .unwrap_or_else(|| pins.iter().next().cloned().unwrap_or_default()),
            pins,
            // KiCad names a net nobody named, and a label's name can carry the sheet's path.
            name_open: !(kept || powered),
            at_least: false,
        });
    }
    expected.sort_by(|a, b| a.name.cmp(&b.name));
    plan.expected_nets = expected;

    // An end in the open is a wire to nowhere, unless something else of the plan is there.
    let mut open = BTreeSet::new();
    for ((a, _), (b, _)) in ends.iter().flatten() {
        for end in [a, b] {
            let met = board.contacts.iter().any(|c| c.at == *end)
                || board.wires.iter().filter(|w| on_segment(*end, w.a, w.b)).count() > 1;
            if !met && open.insert((end.x.0, end.y.0)) {
                findings.push(warn(
                    "WIRE_END_OPEN",
                    format!(
                        "the wire end at {} is on nothing yet; put a label or another wire there",
                        mm(*end)
                    ),
                    vec![],
                ));
            }
        }
    }
    // A pin that gets a wire is not a no-connect any more.
    for flag in &design.no_connects {
        let wired = new_points.contains(&flag.position)
            || board.wires.iter().any(|w| w.new && on_segment(flag.position, w.a, w.b));
        if wired {
            plan.removals.push(Removal {
                kind: RemovedKind::NoConnect,
                id: flag.id.clone(),
                description: format!("no-connect flag at {}, where a wire arrives", mm(flag.position)),
            });
        }
    }
    let name_at = |p: usize| {
        board
            .given_names(&pieces[p])
            .into_iter()
            .next()
            .or_else(|| pieces[p].nets.iter().next().map(|&n| bare(&nets[n]).to_owned()))
            .unwrap_or_default()
    };
    for (w, &p) in board.wires.iter().zip(&wire_piece).filter(|(w, _)| w.new) {
        plan.operations.push(Operation::AddWire {
            net: name_at(p),
            start: w.a,
            end: w.b,
        });
    }
    for position in board.missing_junctions() {
        plan.operations.push(Operation::AddJunction { position });
    }

    if plan.operations.is_empty() && !has_errors(&findings) {
        findings.push(warn(
            "NOTHING_TO_CHANGE",
            "the wires and symbols asked for are already there".into(),
            vec![],
        ));
    }
    if plan.operations.len() > MAX_OPERATIONS {
        findings.push(error(
            "PLAN_TOO_LARGE",
            format!(
                "the plan has {} operations; the limit is {MAX_OPERATIONS}",
                plan.operations.len()
            ),
            vec![],
        ));
    }
    plan.findings = findings;
    plan
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schematic::{DesignLabel, DesignNoConnect, DesignSymbol, DesignWire, NetPin};

    fn g(x: i64, y: i64) -> Point {
        Point::new(Nm(x * GRID.0), Nm(y * GRID.0))
    }

    fn library() -> BTreeMap<LibraryId, LibrarySymbol> {
        crate::plan::tests::library()
    }

    fn part(reference: &str, at: Point) -> DesignSymbol {
        DesignSymbol {
            id: format!("id-{reference}"),
            reference: reference.into(),
            library_id: "Device:R".into(),
            position: at,
            unit: 1,
            ..Default::default()
        }
    }

    fn net(name: &str, pins: &[&str]) -> NetInfo {
        NetInfo {
            name: name.into(),
            pins: pins
                .iter()
                .map(|p| {
                    let (reference, pin) = p.split_once('.').unwrap();
                    NetPin {
                        reference: reference.into(),
                        pin: pin.into(),
                        symbol_id: crate::ids::Kiid::new("00000000-0000-4000-8000-000000000000").unwrap(),
                    }
                })
                .collect(),
            other_items: 0,
        }
    }

    /// Three resistors in a row, pins 3 grid steps above and below, nothing connected.
    fn row() -> (SchematicDesign, Vec<NetInfo>) {
        let design = SchematicDesign {
            symbols: vec![part("R1", g(20, 20)), part("R2", g(30, 20)), part("R3", g(40, 20))],
            ..Default::default()
        };
        let nets = ["R1", "R2", "R3"]
            .iter()
            .flat_map(|r| [1, 2].map(|p| net(&format!("unconnected-({r}-Pad{p})"), &[&format!("{r}.{p}")])))
            .collect();
        (design, nets)
    }

    fn pin(text: &str) -> WireEnd {
        let (reference, pin) = text.split_once('.').unwrap();
        WireEnd::Pin {
            reference: reference.into(),
            pin: pin.into(),
        }
    }

    fn wire(from: &str, to: &str) -> WireAdd {
        WireAdd {
            from: pin(from),
            via: vec![],
            to: pin(to),
        }
    }

    fn request(wires: Vec<WireAdd>) -> WireRequest {
        WireRequest {
            wires,
            ..Default::default()
        }
    }

    fn codes(plan: &OperationPlan) -> Vec<&'static str> {
        plan.findings.iter().map(|f| f.code).collect()
    }

    fn expected<'a>(plan: &'a OperationPlan, pin: &str) -> &'a ExpectedNet {
        plan.expected_nets.iter().find(|e| e.pins.contains(pin)).unwrap()
    }

    /// Seen on a seven-sheet board: `#PWR01` is a ground symbol here and a +3V3 symbol elsewhere,
    /// and drawing this sheet's wires again seemed to join the two nets.
    #[test]
    fn a_power_symbol_reference_used_on_another_sheet_names_no_net_here() {
        let library = library();
        let symbol = power_symbol(&library, "GND").unwrap();
        let mut ground = part("#PWR01", g(20, 23) - symbol.pins[0].local);
        ground.library_id = "power:GND".into();
        ground.value = "GND".into();
        let design = SchematicDesign {
            symbols: vec![part("R1", g(20, 20)), part("R2", g(30, 20)), ground],
            ..Default::default()
        };
        let nets = vec![
            net("+3V3", &["U9.1", "#PWR01.1"]),
            net("GND", &["R1.2", "U9.2"]),
            net("Net-(R2-Pad2)", &["R2.2", "R1.1"]),
        ];
        let (view, _) = crate::hierarchy::port_view(&design, &library, &nets, "/Sheet/");
        let plan = plan_wires(&design, &view, &library, &request(vec![wire("R1.2", "R2.2")]));
        assert!(!has_errors(&plan.findings), "{:?}", plan.findings);
        assert_eq!(
            expected(&plan, "U9.1").pins,
            BTreeSet::from(["U9.1".into()]),
            "+3V3 is untouched"
        );
        assert!(expected(&plan, "U9.2").pins.contains("R2.2"));
    }

    #[test]
    fn two_pins_are_wired_around_what_is_between_them() {
        let (design, nets) = row();
        let plan = plan_wires(&design, &nets, &library(), &request(vec![wire("R1.1", "R3.2")]));
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        assert_eq!(
            expected(&plan, "R1.1").pins,
            BTreeSet::from(["R1.1".into(), "R3.2".into()])
        );
        assert!(expected(&plan, "R1.1").name_open);
        let segments: Vec<(Point, Point)> = plan
            .operations
            .iter()
            .filter_map(|op| match op {
                Operation::AddWire { start, end, .. } => Some((*start, *end)),
                _ => None,
            })
            .collect();
        assert_eq!(segments[0].0, g(20, 17));
        assert_eq!(segments[segments.len() - 1].1, g(40, 23));
        for (a, b) in &segments {
            assert!(a.x == b.x || a.y == b.y);
            for other in [g(20, 23), g(30, 17), g(30, 23), g(40, 17)] {
                assert!(!on_segment(other, *a, *b), "{a:?} to {b:?} touches a pin at {other:?}");
            }
        }
    }

    #[test]
    fn a_wire_onto_a_wire_gets_a_junction() {
        let (design, nets) = row();
        let straight = WireAdd {
            via: vec![g(20, 10), g(40, 10)],
            ..wire("R1.1", "R3.1")
        };
        let tee = WireAdd {
            from: pin("R2.1"),
            via: vec![],
            to: WireEnd::Point(g(30, 10)),
        };
        let plan = plan_wires(&design, &nets, &library(), &request(vec![straight, tee]));
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        let dots: Vec<Point> = plan
            .operations
            .iter()
            .filter_map(|op| match op {
                Operation::AddJunction { position } => Some(*position),
                _ => None,
            })
            .collect();
        assert_eq!(dots, [g(30, 10)]);
        assert_eq!(expected(&plan, "R2.1").pins.len(), 3);
    }

    #[test]
    fn a_wire_that_touches_another_net_on_the_way_is_refused() {
        let (design, nets) = row();
        // Straight along the upper pins, over R2's.
        let along = WireAdd {
            via: vec![g(25, 17)],
            ..wire("R1.1", "R3.1")
        };
        let plan = plan_wires(&design, &nets, &library(), &request(vec![along]));
        assert_eq!(codes(&plan), ["WIRE_TOUCHES_OTHER_NET"]);
        assert!(plan.findings[0].message.contains("R2.1"), "{:?}", plan.findings);
        // Without the corners a way around is found.
        let plan = plan_wires(&design, &nets, &library(), &request(vec![wire("R1.1", "R3.1")]));
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        assert_eq!(expected(&plan, "R1.1").pins.len(), 2);
    }

    /// The row with R1.1 on net A and R3.1 on net B, each by a label on its pin.
    fn labelled() -> (SchematicDesign, Vec<NetInfo>) {
        let (mut design, mut nets) = row();
        for (r, text, at) in [("R1", "A", g(20, 17)), ("R3", "B", g(40, 17))] {
            design.labels.push(DesignLabel {
                id: format!("label-{text}"),
                text: text.into(),
                position: at,
                direction: Dir::Up,
            });
            nets.iter_mut()
                .find(|n| n.name == format!("unconnected-({r}-Pad1)"))
                .unwrap()
                .name = format!("/{text}");
        }
        (design, nets)
    }

    /// Seen on a real sheet whose wires were drawn again: the labels between their ends were still
    /// there, and each wire went around its own.
    #[test]
    fn a_wire_goes_straight_over_a_label_that_waits_for_it() {
        let (mut design, nets) = row();
        design.labels.push(DesignLabel {
            id: "label".into(),
            text: "VBAT".into(),
            position: g(25, 17),
            direction: Dir::Up,
        });
        let line = WireAdd {
            from: WireEnd::Point(g(20, 17)),
            via: vec![],
            to: WireEnd::Point(g(30, 17)),
        };
        let plan = plan_wires(&design, &nets, &library(), &request(vec![line]));
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        let wires: Vec<_> = plan
            .operations
            .iter()
            .filter(|op| matches!(op, Operation::AddWire { .. }))
            .collect();
        assert!(
            matches!(wires[..], [Operation::AddWire { start, end, .. }] if start.y == end.y),
            "{wires:?}"
        );
        let e = expected(&plan, "R1.1");
        assert_eq!((e.name.as_str(), e.pins.len()), ("VBAT", 2));
    }

    #[test]
    fn named_nets_are_joined_only_when_both_are_named() {
        let (design, nets) = labelled();
        let plan = plan_wires(&design, &nets, &library(), &request(vec![wire("R1.1", "R3.1")]));
        assert_eq!(codes(&plan), ["WIRE_WOULD_JOIN_NETS"]);
        assert_eq!(plan.findings[0].objects, ["A", "B"]);
        let mut half = request(vec![wire("R1.1", "R3.1")]);
        half.join = vec!["A".into()];
        assert_eq!(
            codes(&plan_wires(&design, &nets, &library(), &half)),
            ["WIRE_WOULD_JOIN_NETS"]
        );
        half.join.push("B".into());
        let plan = plan_wires(&design, &nets, &library(), &half);
        assert_eq!(codes(&plan), ["WIRE_JOINS_NETS"]);
        let both = expected(&plan, "R1.1");
        assert!(both.pins.contains("R3.1") && both.name_open);
        // A pin with no net joins a named one freely, and takes its name.
        let plan = plan_wires(&design, &nets, &library(), &request(vec![wire("R1.1", "R2.1")]));
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        let a = expected(&plan, "R2.1");
        assert_eq!((a.name.as_str(), a.name_open), ("A", false));
        assert_eq!(expected(&plan, "R3.1").name, "B");
    }

    #[test]
    fn a_power_symbol_names_a_pin_and_its_net() {
        let (design, mut nets) = row();
        nets.push(net("GND", &["C9.2"]));
        let mut req = request(vec![wire("R1.2", "R2.2")]);
        req.power = vec![PowerAdd {
            net: "GND".into(),
            at: pin("R1.2"),
            direction: None,
        }];
        req.taken = BTreeSet::from(["#PWR01".to_owned()]);
        let plan = plan_wires(&design, &nets, &library(), &req);
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        let Operation::PlacePowerSymbol {
            net,
            reference,
            position,
            ..
        } = &plan.operations[0]
        else {
            panic!("{:?}", plan.operations)
        };
        assert_eq!(
            (net.as_str(), reference.as_str(), *position),
            ("GND", "#PWR02", g(20, 23))
        );
        let gnd = expected(&plan, "R2.2");
        assert_eq!(
            gnd.pins,
            BTreeSet::from(["C9.2".into(), "R1.2".into(), "R2.2".into()]),
            "the net goes on elsewhere"
        );
        assert_eq!((gnd.name.as_str(), gnd.name_open), ("GND", false));
        // On a pin of another named net it is a join like any other.
        let (design, nets) = labelled();
        let mut req = request(vec![]);
        req.power = vec![PowerAdd {
            net: "GND".into(),
            at: pin("R1.1"),
            direction: None,
        }];
        assert_eq!(
            codes(&plan_wires(&design, &nets, &library(), &req)),
            ["WIRE_WOULD_JOIN_NETS"]
        );
        req.power[0].net = "+9V9".into();
        assert_eq!(
            codes(&plan_wires(&design, &nets, &library(), &req)),
            ["POWER_SYMBOL_UNKNOWN"]
        );
    }

    #[test]
    fn wires_already_there_are_joined_and_no_connects_make_way() {
        let (mut design, mut nets) = row();
        design.wires.push(DesignWire {
            id: "w".into(),
            start: g(30, 17),
            end: g(30, 12),
        });
        design.no_connects.push(DesignNoConnect {
            id: "nc".into(),
            position: g(20, 17),
        });
        // R3.1 already goes to R2.1, by a wire elsewhere.
        nets.retain(|n| !n.pins.iter().any(|p| p.pin == "1" && p.reference != "R1"));
        nets.push(net("Net-(R2-Pad1)", &["R2.1", "R3.1"]));
        let to_wire = WireAdd {
            from: pin("R1.1"),
            via: vec![g(20, 14)],
            to: WireEnd::Point(g(30, 14)),
        };
        let plan = plan_wires(&design, &nets, &library(), &request(vec![to_wire]));
        assert!(plan.findings.is_empty(), "{:?}", plan.findings);
        assert_eq!(expected(&plan, "R1.1").pins.len(), 3);
        assert_eq!(plan.removals.len(), 1);
        assert_eq!(plan.removals[0].kind, RemovedKind::NoConnect);
        assert!(plan
            .operations
            .iter()
            .any(|op| matches!(op, Operation::AddJunction { position } if *position == g(30, 14))));
    }

    #[test]
    fn bad_ends_are_explained() {
        let (design, nets) = row();
        let plan = plan_wires(
            &design,
            &nets,
            &library(),
            &request(vec![
                wire("R1.7", "R2.1"),
                wire("R9.1", "R2.1"),
                wire("R1.1", "R1.1"),
                WireAdd {
                    from: pin("R1.1"),
                    via: vec![],
                    to: WireEnd::Point(g(20, 5)),
                },
            ]),
        );
        assert_eq!(
            codes(&plan),
            ["WIRE_UNKNOWN_PIN", "WIRE_UNKNOWN_PIN", "WIRE_EMPTY", "WIRE_END_OPEN"]
        );
        assert!(plan.findings[0].message.contains("it has 1, 2"), "{:?}", plan.findings);
    }
}
