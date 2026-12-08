// SPDX-License-Identifier: GPL-3.0-or-later
//! The estimate tool (Phase 21.5): `pcb_estimate` gives each power rail's drop to its loads and
//! its hottest copper, and each controlled net's impedance as routed, from the board and its
//! stackup, each labelled with its method and assumptions (X10). `pcb_review` gets the same
//! estimates for the nets with intent, and their findings.

use std::collections::BTreeMap;
use std::sync::Arc;

use kicad_domain::estimates::{self, Options, RailEstimate, RailSpec, RoutedImpedance};
use kicad_domain::intent::{self, IntentKind};
use kicad_domain::ToolError;
use kicad_session::BoardSession;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::intent_tools::{intent_path, limits, read_intent};
use super::{bad_arg, board_provenance, envelope, KicadAiServer};

/// A load: a pad (`REF.PAD`), or a pad and its current.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LoadArg {
    Pad(String),
    Detail {
        pad: String,
        /// Its current, A (default: an equal share of the rail's amps).
        #[serde(default)]
        amps: Option<f64>,
    },
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RailArg {
    pub net: String,
    /// The rail's current, A (default: the intent's, or the loads' sum).
    #[serde(default)]
    pub amps: Option<f64>,
    /// The pad feeding it, REF.PAD (a regulator's output, a connector pin).
    #[serde(default)]
    pub source: Option<String>,
    /// The pads drawing from it.
    #[serde(default)]
    pub loads: Vec<LoadArg>,
    /// The drop allowed to any load, mV (DROP_TOO_HIGH above it).
    #[serde(default)]
    pub max_drop_mv: Option<f64>,
    /// The temperature rise allowed, °C (TRACK_HOT above it; default the intent's, else 10).
    #[serde(default)]
    pub max_rise_c: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PcbEstimateArgs {
    #[serde(rename = "session", alias = "session_id")]
    pub session_id: String,
    /// Rails to estimate, or to estimate differently from the intent (a rail given here replaces
    /// the intent's for that net).
    #[serde(default)]
    pub rails: Vec<RailArg>,
    /// Only these nets (default: every net with intent, and the rails given).
    #[serde(default)]
    pub nets: Vec<String>,
    /// The copper's temperature for its resistance, °C (default 25).
    #[serde(default)]
    pub temperature_c: Option<f64>,
    /// Via barrel plating, mm (default 0.025).
    #[serde(default)]
    pub plating_mm: Option<f64>,
    /// List every track and via of each rail with its current, drop, heat, and rise (default:
    /// the five hottest).
    #[serde(default)]
    pub all_elements: bool,
    /// Keep the estimate in the project's journal.
    #[serde(default)]
    pub record: bool,
}

/// What the estimates of a board give.
pub struct Estimates {
    pub rails: Vec<RailEstimate>,
    pub impedances: Vec<RoutedImpedance>,
    pub skipped: Vec<String>,
    pub options: Options,
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// A rail as people read it: rounded, and at most `keep` elements.
fn rail_json(r: &RailEstimate, keep: Option<usize>) -> Value {
    let mut v = serde_json::to_value(r).unwrap_or_default();
    let round_el = |e: &mut Value| {
        for (k, d) in [
            ("ohms", 6.0),
            ("amps", 4.0),
            ("drop_mv", 3.0),
            ("watts", 5.0),
            ("rise_c", 2.0),
            ("length_mm", 3.0),
            ("width_mm", 4.0),
        ] {
            if let Some(x) = e.get(k).and_then(Value::as_f64) {
                let f = 10f64.powf(d);
                e[k] = ((x * f).round() / f).into();
            }
        }
    };
    if let Some(list) = v.get_mut("elements").and_then(Value::as_array_mut) {
        if let Some(n) = keep {
            list.truncate(n);
        }
        list.iter_mut().for_each(round_el);
    }
    if let Some(h) = v.get_mut("hottest") {
        round_el(h);
    }
    if let Some(w) = v.get_mut("worst") {
        round_el(w);
    }
    if let Some(list) = v.get_mut("loads").and_then(Value::as_array_mut) {
        for l in list {
            round_el(l);
        }
    }
    for k in ["watts", "track_length_mm"] {
        if let Some(x) = v.get(k).and_then(Value::as_f64) {
            v[k] = if k == "watts" {
                ((x * 1e5).round() / 1e5).into()
            } else {
                r3(x).into()
            };
        }
    }
    v
}

fn impedance_json(z: &RoutedImpedance) -> Value {
    let mut v = serde_json::to_value(z).unwrap_or_default();
    if let Some(runs) = v.get_mut("runs").and_then(Value::as_array_mut) {
        for r in runs {
            for k in ["z_ohm", "length_mm"] {
                if let Some(x) = r.get(k).and_then(Value::as_f64) {
                    r[k] = if k == "z_ohm" {
                        ((x * 10.0).round() / 10.0).into()
                    } else {
                        r3(x).into()
                    };
                }
            }
        }
    }
    for k in ["min_ohm", "max_ohm"] {
        if let Some(x) = v.get(k).and_then(Value::as_f64) {
            v[k] = ((x * 10.0).round() / 10.0).into();
        }
    }
    v
}

impl KicadAiServer {
    /// The estimates for a board: the rails and controlled nets of its intent, with `extra` rails
    /// replacing the intent's, limited to `only` when given.
    pub(crate) async fn estimates(
        &self,
        board: &Arc<BoardSession>,
        data: &kicad_domain::board::Board,
        extra: &[RailArg],
        only: &[String],
        options: Options,
    ) -> Result<Estimates, ToolError> {
        let stackup = board.stackup().await?;
        let file = read_intent(&intent_path(board))?;
        let state = board.read_rules().await?;
        for n in extra.iter().map(|r| &r.net).chain(only) {
            if !data.nets.contains(n) {
                return Err(bad_arg(format!("the board has no net '{n}' (use pcb_list_nets)")));
            }
        }
        let wanted = |n: &str| only.is_empty() || only.iter().any(|o| o == n);
        let mut specs: BTreeMap<String, RailSpec> = BTreeMap::new();
        let mut controlled: Vec<(String, String, f64, f64, Option<f64>)> = Vec::new();
        let mut skipped = Vec::new();
        if let Some(file) = &file {
            let (derived, _) = intent::derive(&file.classes, &stackup, &limits(&state));
            let pairs = intent::intent_pairs(data, &file.classes, &state);
            for (c, d) in file.classes.iter().zip(&derived.classes) {
                let nets: Vec<&String> = data
                    .nets
                    .iter()
                    .filter(|n| intent::class_of(&state, n) == c.class && wanted(n))
                    .collect();
                match &c.intent {
                    IntentKind::Power {
                        amps,
                        temperature_rise_c,
                        max_drop_mv,
                        source,
                        loads,
                        ..
                    } => {
                        for n in nets {
                            let on = |p: &String| {
                                p.rsplit_once('.').is_some_and(|(r, pad)| {
                                    data.footprints.iter().any(|f| {
                                        f.reference == r && f.pads.iter().any(|q| q.number == pad && &q.net == n)
                                    })
                                })
                            };
                            let src = source.clone().filter(on);
                            let lds: Vec<(String, Option<f64>)> =
                                loads.iter().filter(|p| on(p)).map(|p| (p.clone(), None)).collect();
                            specs.insert(
                                n.clone(),
                                RailSpec {
                                    net: n.clone(),
                                    amps: *amps,
                                    source: if lds.is_empty() { None } else { src },
                                    loads: lds,
                                    max_drop_mv: *max_drop_mv,
                                    max_rise_c: *temperature_rise_c,
                                },
                            );
                        }
                    }
                    IntentKind::Impedance { z0_ohm, tolerance_pct } => {
                        for n in nets {
                            controlled.push((n.clone(), c.class.clone(), *z0_ohm, *tolerance_pct, None));
                        }
                    }
                    IntentKind::DiffPair {
                        zdiff_ohm,
                        tolerance_pct,
                        gap_mm,
                        ..
                    } => {
                        let designed = d.layers.first().and_then(|v| v.gap_mm).or(*gap_mm);
                        for n in nets {
                            // The gap as routed where the pair runs together, else as designed.
                            let measured = pairs.iter().find(|(_, p)| &p.p == n || &p.n == n).and_then(|(_, p)| {
                                let w = d.layers.first().map(|v| v.width_mm).unwrap_or(0.2);
                                let g = designed.unwrap_or(0.2);
                                kicad_domain::diff_pairs::measure(
                                    data,
                                    p,
                                    kicad_domain::Nm((w * 1e6) as i64),
                                    kicad_domain::Nm((g * 1e6) as i64),
                                    stackup.thickness_mm(),
                                    6.0,
                                    1000.0,
                                )
                                .gap_mean_mm
                            });
                            controlled.push((
                                n.clone(),
                                c.class.clone(),
                                *zdiff_ohm,
                                *tolerance_pct,
                                measured.or(designed).or(Some(0.2)),
                            ));
                        }
                    }
                    _ => {}
                }
            }
        }
        for r in extra {
            let base = specs.remove(&r.net);
            for (what, v, lo, hi) in [
                ("amps", r.amps, 0.0, 100.0),
                ("max_drop_mv", r.max_drop_mv, 0.0, 1e5),
                ("max_rise_c", r.max_rise_c, 0.0, 200.0),
            ] {
                if let Some(x) = v {
                    if !x.is_finite() || x <= lo || x > hi {
                        return Err(bad_arg(format!("{}: {what} is above {lo} and at most {hi}", r.net)));
                    }
                }
            }
            let loads: Vec<(String, Option<f64>)> = if r.loads.is_empty() {
                base.as_ref().map(|b| b.loads.clone()).unwrap_or_default()
            } else {
                r.loads
                    .iter()
                    .map(|l| match l {
                        LoadArg::Pad(p) => (p.clone(), None),
                        LoadArg::Detail { pad, amps } => (pad.clone(), *amps),
                    })
                    .collect()
            };
            for (p, a) in &loads {
                if a.is_some_and(|a| !a.is_finite() || a < 0.0 || a > 100.0) {
                    return Err(bad_arg(format!("{}: {p}'s amps is 0 to 100", r.net)));
                }
            }
            let given: f64 = loads.iter().filter_map(|l| l.1).sum();
            let amps = r
                .amps
                .or(base.as_ref().map(|b| b.amps))
                .or((given > 0.0 && loads.iter().all(|l| l.1.is_some())).then_some(given))
                .ok_or_else(|| {
                    bad_arg(format!(
                        "{}: give its amps (or each load's), or set it with pcb_intent_plan (kind power)",
                        r.net
                    ))
                })?;
            specs.insert(
                r.net.clone(),
                RailSpec {
                    net: r.net.clone(),
                    amps,
                    source: r.source.clone().or(base.as_ref().and_then(|b| b.source.clone())),
                    loads,
                    max_drop_mv: r.max_drop_mv.or(base.as_ref().and_then(|b| b.max_drop_mv)),
                    max_rise_c: r.max_rise_c.or(base.as_ref().map(|b| b.max_rise_c)).unwrap_or(10.0),
                },
            );
        }
        let mut rails = Vec::new();
        for spec in specs.values() {
            if !data.tracks.iter().any(|t| t.net == spec.net) {
                skipped.push(format!("{}: not routed yet", spec.net));
                continue;
            }
            let net = estimates::network(data, &spec.net, &stackup, &options);
            rails.push(estimates::rail(&net, spec).map_err(bad_arg)?);
        }
        let mut impedances = Vec::new();
        for (n, class, target, tol, gap) in controlled {
            if !data.tracks.iter().any(|t| t.net == n) {
                skipped.push(format!("{n}: not routed yet"));
                continue;
            }
            let net = estimates::network(data, &n, &stackup, &options);
            impedances.push(estimates::routed_impedance(
                &net,
                &stackup,
                &class,
                target,
                tol,
                gap,
                target * 0.02,
            ));
        }
        Ok(Estimates {
            rails,
            impedances,
            skipped,
            options,
        })
    }

    /// For pcb_review (21.5): the estimates of the nets with intent, a summary and findings.
    pub(crate) async fn review_estimates(
        &self,
        board: &Arc<BoardSession>,
        data: &kicad_domain::board::Board,
    ) -> Result<Option<(Value, Vec<kicad_domain::board::BoardIssue>)>, ToolError> {
        if read_intent(&intent_path(board))?.is_none() {
            return Ok(None);
        }
        let e = self.estimates(board, data, &[], &[], Options::default()).await?;
        let issues = estimates::findings(&e.rails, &e.impedances);
        let summary = json!({
            "rails": e.rails.iter().map(|r| json!({
                "net": r.net,
                "amps": r.amps,
                "method": r.method,
                "worst_drop_mv": r.worst.as_ref().map(|w| r3(w.drop_mv)),
                "worst_load": r.worst.as_ref().map(|w| w.pad.clone()),
                "hottest_rise_c": r.hottest.as_ref().map(|h| r2(h.rise_c)),
                "hottest": r.hottest.as_ref().map(|h| h.element.id.clone()),
            })).collect::<Vec<_>>(),
            "impedance": e.impedances.iter().map(|z| json!({
                "net": z.net,
                "target_ohm": z.target_ohm,
                "min_ohm": z.min_ohm.map(|x| (x * 10.0).round() / 10.0),
                "max_ohm": z.max_ohm.map(|x| (x * 10.0).round() / 10.0),
                "steps": z.steps.len(),
            })).collect::<Vec<_>>(),
            "skipped": e.skipped,
            "note": "Estimates (DC, tracks and vias only, IPC-2221 heat); pcb_estimate gives the detail and the method.",
        });
        Ok(Some((summary, issues)))
    }
}

#[tool_router(router = estimate_router, vis = "pub(crate)")]
impl KicadAiServer {
    #[tool(
        name = "pcb_estimate",
        description = "Estimate, from the routed board and its stackup, what an engineer would work out by hand: \
for each power rail, the DC drop from its source pad to each load (a nodal solve of its tracks and vias, so \
meshes count), the current, I²R, and IPC-2221 temperature rise of every track and via, the hottest, and the worst \
path; for each net with an impedance or diff-pair intent, the impedance of each width on each layer as routed \
and where it steps (a neck-down, a layer change). By default every net with intent (pcb_intent_plan: a power \
class's amps, source, loads, max_drop_mv, temperature_rise_c); rails gives or replaces a rail (net, amps, \
source, loads as REF.PAD or {pad, amps}). Without a source and loads a rail's heat assumes the whole current \
in every element. Findings DROP_TOO_HIGH, TRACK_HOT, IMPEDANCE_STEP. Each figure is an estimate with its method \
and assumptions; pours and planes are not modelled (a load reached only through a pour is not estimated), nor \
AC effects or part heat. Read only."
    )]
    pub async fn pcb_estimate(&self, Parameters(args): Parameters<PcbEstimateArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        let board = match self.board(&args.session_id).await {
            Ok(b) => b,
            Err(e) => return envelope::error(&cid, &e),
        };
        let result = async {
            let temperature_c = args.temperature_c.unwrap_or(estimates::TEMPERATURE_C);
            let plating_mm = args.plating_mm.unwrap_or(estimates::PLATING_MM);
            if !(-55.0..=200.0).contains(&temperature_c) {
                return Err(bad_arg("temperature_c is -55 to 200"));
            }
            if !(0.005..=0.1).contains(&plating_mm) {
                return Err(bad_arg("plating_mm is 0.005 to 0.1"));
            }
            let data = board.read().await?;
            let e = self
                .estimates(
                    &board,
                    &data,
                    &args.rails,
                    &args.nets,
                    Options {
                        temperature_c,
                        plating_mm,
                    },
                )
                .await?;
            Ok::<_, ToolError>(e)
        }
        .await;
        match result {
            Ok(e) => {
                let findings = estimates::findings(&e.rails, &e.impedances);
                let keep = if args.all_elements { None } else { Some(5) };
                let nothing = e.rails.is_empty() && e.impedances.is_empty();
                envelope::ok(
                    &cid,
                    json!({
                        "rails": e.rails.iter().map(|r| rail_json(r, keep)).collect::<Vec<_>>(),
                        "impedance": e.impedances.iter().map(impedance_json).collect::<Vec<_>>(),
                        "findings": findings,
                        "skipped": e.skipped,
                        "method": estimates::method(&e.options),
                        "note": if nothing {
                            "Nothing to estimate: set intent with pcb_intent_plan (power, impedance, diff_pair), or give rails, on routed nets."
                        } else {
                            "Estimates, not a simulation: each figure follows from the method given. Confirm what matters with a field solver or a measurement."
                        },
                    }),
                    board_provenance(&board),
                    e.skipped.clone(),
                )
            }
            Err(e) => envelope::error(&cid, &e),
        }
    }
}
