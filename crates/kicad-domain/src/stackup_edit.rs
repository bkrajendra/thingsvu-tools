// SPDX-License-Identifier: GPL-3.0-or-later
//! The board's stackup from a plan (Phase 19.1): a preset or the stackup as it is, then the copper
//! layer count, copper weights, dielectric thicknesses and materials, and the finish; checked for
//! symmetry, total thickness, and plausible values; and what it changes for the impedances.

use serde::Serialize;

use crate::impedance::{StackLayer, Stackup};
use crate::validation::{Finding, Severity};

/// One ounce of copper per square foot, in mm.
pub const OZ_MM: f64 = 0.035;

/// A stackup to start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Preset {
    /// KiCad's default two-layer board: 1 oz copper, a 1.51 mm FR-4 core.
    TwoLayer1_6,
    /// A common four-layer 1.6 mm build: 1 oz outer, 0.5 oz inner copper, two 0.21 mm 7628
    /// prepregs around a 1.065 mm core. Check it against your fab's own published stackup.
    FourLayer1_6,
    /// A six-layer 1.6 mm build: 1 oz outer, 0.5 oz inner, prepregs of 0.1 mm and two cores.
    SixLayer1_6,
}

/// One dielectric to change, counted from the top (0 is between the top copper and the next).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DielectricChange {
    pub index: usize,
    pub thickness_mm: Option<f64>,
    pub epsilon_r: Option<f64>,
    pub loss_tangent: Option<f64>,
    pub material: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StackupRequest {
    pub preset: Option<Preset>,
    /// An even number from 2 to 32.
    pub copper_layers: Option<usize>,
    pub outer_copper_oz: Option<f64>,
    pub inner_copper_oz: Option<f64>,
    pub dielectrics: Vec<DielectricChange>,
    pub finish: Option<String>,
    /// The finished thickness the stackup should add up to (checked, not forced).
    pub target_thickness_mm: Option<f64>,
}

/// A stackup to write, with the finish.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StackupTarget {
    pub stackup: Stackup,
    pub finish: Option<String>,
}

/// One line of what changes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StackChange {
    pub layer: String,
    pub what: String,
}

fn copper(name: &str, mm: f64) -> StackLayer {
    StackLayer::Copper {
        name: name.to_owned(),
        thickness_mm: mm,
    }
}

fn dielectric(name: &str, mm: f64, er: f64, material: &str) -> StackLayer {
    StackLayer::Dielectric {
        name: name.to_owned(),
        thickness_mm: mm,
        epsilon_r: er,
        loss_tangent: 0.02,
        material: material.to_owned(),
    }
}

/// KiCad's name for copper layer `i` of `n`: F.Cu, In1.Cu, …, B.Cu.
pub fn copper_name(i: usize, n: usize) -> String {
    if i == 0 {
        "F.Cu".into()
    } else if i + 1 == n {
        "B.Cu".into()
    } else {
        format!("In{i}.Cu")
    }
}

/// A stackup with `n` copper layers and the given dielectrics (top to bottom).
fn build(n: usize, outer: f64, inner: f64, dielectrics: &[(f64, f64, &str)]) -> Stackup {
    let mut layers = Vec::new();
    for i in 0..n {
        let t = if i == 0 || i + 1 == n { outer } else { inner };
        layers.push(copper(&copper_name(i, n), t));
        if let Some((mm, er, mat)) = dielectrics.get(i).filter(|_| i + 1 < n) {
            layers.push(dielectric(&format!("dielectric {}", i + 1), *mm, *er, mat));
        }
    }
    Stackup { layers, source: "plan" }
}

pub fn preset(p: Preset) -> Stackup {
    match p {
        Preset::TwoLayer1_6 => build(2, OZ_MM, OZ_MM, &[(1.51, 4.5, "FR4")]),
        Preset::FourLayer1_6 => build(
            4,
            OZ_MM,
            OZ_MM / 2.0,
            &[(0.2104, 4.4, "7628"), (1.065, 4.6, "FR4"), (0.2104, 4.4, "7628")],
        ),
        Preset::SixLayer1_6 => build(
            6,
            OZ_MM,
            OZ_MM / 2.0,
            &[
                (0.1, 4.1, "2116"),
                (0.5, 4.6, "FR4"),
                (0.2, 4.4, "7628"),
                (0.5, 4.6, "FR4"),
                (0.1, 4.1, "2116"),
            ],
        ),
    }
}

/// A generic stackup with `n` layers and the total thickness of `like` (or 1.6 mm), the outer
/// dielectrics thin prepregs and the rest cores.
fn generic(n: usize, like: &Stackup) -> Stackup {
    match n {
        2 => return preset(Preset::TwoLayer1_6),
        4 => return preset(Preset::FourLayer1_6),
        6 => return preset(Preset::SixLayer1_6),
        _ => {}
    }
    let total = if like.thickness_mm() > 0.4 {
        like.thickness_mm()
    } else {
        1.6
    };
    let copper_total = 2.0 * OZ_MM + (n as f64 - 2.0) * OZ_MM / 2.0;
    let gaps = n - 1;
    let each = ((total - copper_total) / gaps as f64).max(0.075);
    let d: Vec<(f64, f64, &str)> = (0..gaps)
        .map(|i| {
            if i % 2 == 0 {
                (each, 4.4, "7628")
            } else {
                (each, 4.6, "FR4")
            }
        })
        .collect();
    build(n, OZ_MM, OZ_MM / 2.0, &d)
}

fn finding(severity: Severity, code: &'static str, message: String) -> Finding {
    Finding {
        severity,
        code,
        message,
        objects: vec![],
    }
}

/// The stackup a request asks for, from `current`, with what changes and the checks.
pub fn plan_stackup(
    current: &Stackup,
    current_finish: Option<&str>,
    request: &StackupRequest,
) -> (StackupTarget, Vec<StackChange>, Vec<Finding>) {
    let mut findings = Vec::new();
    let mut target = match request.preset {
        Some(p) => preset(p),
        None => Stackup {
            layers: current.layers.clone(),
            source: "plan",
        },
    };
    if let Some(n) = request.copper_layers {
        if !(2..=32).contains(&n) || n % 2 != 0 {
            findings.push(finding(
                Severity::Error,
                "STACKUP_LAYER_COUNT",
                format!("{n} copper layers: give an even number from 2 to 32"),
            ));
        } else if n != target.copper_layers().len() {
            target = generic(n, &target);
        }
    }
    let n = target.copper_layers().len();
    for layer in &mut target.layers {
        if let StackLayer::Copper { name, thickness_mm } = layer {
            let outer = name == "F.Cu" || name == "B.Cu";
            match (outer, request.outer_copper_oz, request.inner_copper_oz) {
                (true, Some(oz), _) | (false, _, Some(oz)) => {
                    if !(0.25..=6.0).contains(&oz) {
                        findings.push(finding(
                            Severity::Error,
                            "STACKUP_COPPER",
                            format!("{oz} oz copper on {name} is outside 0.25 to 6 oz"),
                        ));
                    }
                    *thickness_mm = oz * OZ_MM;
                }
                _ => {}
            }
        }
    }
    let dielectric_count = target
        .layers
        .iter()
        .filter(|l| matches!(l, StackLayer::Dielectric { .. }))
        .count();
    for change in &request.dielectrics {
        let Some(StackLayer::Dielectric {
            name,
            thickness_mm,
            epsilon_r,
            loss_tangent,
            material,
        }) = target
            .layers
            .iter_mut()
            .filter(|l| matches!(l, StackLayer::Dielectric { .. }))
            .nth(change.index)
        else {
            findings.push(finding(
                Severity::Error,
                "STACKUP_NO_DIELECTRIC",
                format!(
                    "there is no dielectric {} (the stackup has {dielectric_count}, counted from 0 at the top)",
                    change.index
                ),
            ));
            continue;
        };
        if let Some(t) = change.thickness_mm {
            if !(0.025..=3.2).contains(&t) {
                findings.push(finding(
                    Severity::Error,
                    "STACKUP_THICKNESS",
                    format!("{name}: {t} mm is outside 0.025 to 3.2 mm"),
                ));
            }
            *thickness_mm = t;
        }
        if let Some(e) = change.epsilon_r {
            if !(1.0..=12.0).contains(&e) {
                findings.push(finding(
                    Severity::Error,
                    "STACKUP_EPSILON",
                    format!("{name}: εr {e} is outside 1 to 12"),
                ));
            }
            *epsilon_r = e;
        }
        if let Some(l) = change.loss_tangent {
            if !(0.0..=0.1).contains(&l) {
                findings.push(finding(
                    Severity::Error,
                    "STACKUP_LOSS",
                    format!("{name}: loss tangent {l} is outside 0 to 0.1"),
                ));
            }
            *loss_tangent = l;
        }
        if let Some(m) = &change.material {
            *material = m.clone();
        }
    }
    // Symmetry: a board that is not mirrored about its middle bows when it is pressed.
    let summary: Vec<(bool, f64, f64)> = target
        .layers
        .iter()
        .map(|l| match l {
            StackLayer::Copper { thickness_mm, .. } => (true, *thickness_mm, 0.0),
            StackLayer::Dielectric {
                thickness_mm,
                epsilon_r,
                ..
            } => (false, *thickness_mm, *epsilon_r),
        })
        .collect();
    let mirrored = summary
        .iter()
        .zip(summary.iter().rev())
        .all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() < 1e-6 && (a.2 - b.2).abs() < 1e-6);
    if !mirrored {
        findings.push(finding(
            Severity::Warning,
            "STACKUP_NOT_SYMMETRIC",
            "the stackup is not mirrored about its middle; an unbalanced board can bow in the press".into(),
        ));
    }
    if let Some(t) = request.target_thickness_mm {
        let have = target.thickness_mm();
        if (have - t).abs() > t * 0.1 {
            findings.push(finding(
                Severity::Warning,
                "STACKUP_TOTAL",
                format!("the layers add up to {have:.3} mm, not the {t:.3} mm asked (more than 10% off)"),
            ));
        }
    }
    findings.push(finding(
        Severity::Warning,
        "STACKUP_CHECK_WITH_FAB",
        "thicknesses and εr are nominal; use your fab's published stackup for controlled impedance".into(),
    ));
    let finish = request.finish.clone().or_else(|| current_finish.map(str::to_owned));
    let mut changes = Vec::new();
    let describe = |l: &StackLayer| match l {
        StackLayer::Copper { name, thickness_mm } => (name.clone(), format!("copper {:.1} µm", thickness_mm * 1000.0)),
        StackLayer::Dielectric {
            name,
            thickness_mm,
            epsilon_r,
            material,
            ..
        } => (name.clone(), format!("{material} {thickness_mm:.4} mm εr {epsilon_r}")),
    };
    let before: Vec<(String, String)> = current.layers.iter().map(describe).collect();
    let after: Vec<(String, String)> = target.layers.iter().map(describe).collect();
    if before.len() != after.len() || current.copper_layers().len() != n {
        changes.push(StackChange {
            layer: "board".into(),
            what: format!("{} copper layers to {n}", current.copper_layers().len()),
        });
    }
    for (i, (name, what)) in after.iter().enumerate() {
        // Dielectrics are compared by their values: KiCad reads their names back empty.
        if before.get(i).map(|(_, w)| w) != Some(what) {
            changes.push(StackChange {
                layer: name.clone(),
                what: match before.get(i) {
                    Some((_, was)) if before.len() == after.len() => format!("{was} → {what}"),
                    _ => what.clone(),
                },
            });
        }
    }
    if finish.as_deref() != current_finish {
        changes.push(StackChange {
            layer: "finish".into(),
            what: format!(
                "{} → {}",
                current_finish.unwrap_or("none"),
                finish.as_deref().unwrap_or("none")
            ),
        });
    }
    (
        StackupTarget {
            stackup: target,
            finish,
        },
        changes,
        findings,
    )
}

/// The width of a 50 Ω track on each copper layer of a stackup (mm, rounded to a µm).
pub fn widths_50_ohm(s: &Stackup) -> Vec<(String, Option<f64>)> {
    s.copper_layers()
        .iter()
        .map(|l| {
            (
                (*l).to_owned(),
                s.geometry(l)
                    .and_then(|g| g.width_for(50.0, None))
                    .map(crate::impedance::um),
            )
        })
        .collect()
}

/// What differs between a planned stackup and one read back (empty when they agree to a µm and
/// 0.01 in εr).
pub fn verify_stackup(planned: &Stackup, read: &Stackup) -> Vec<String> {
    let mut out = Vec::new();
    if planned.layers.len() != read.layers.len() {
        out.push(format!(
            "{} layers planned, {} read back",
            planned.layers.len(),
            read.layers.len()
        ));
        return out;
    }
    for (p, r) in planned.layers.iter().zip(&read.layers) {
        match (p, r) {
            (StackLayer::Copper { name, thickness_mm: a }, StackLayer::Copper { thickness_mm: b, .. }) => {
                if (a - b).abs() > 0.001 {
                    out.push(format!("{name}: {a} mm planned, {b} mm read back"));
                }
            }
            (
                StackLayer::Dielectric {
                    name,
                    thickness_mm: a,
                    epsilon_r: ea,
                    ..
                },
                StackLayer::Dielectric {
                    thickness_mm: b,
                    epsilon_r: eb,
                    ..
                },
            ) => {
                if (a - b).abs() > 0.001 || (ea - eb).abs() > 0.01 {
                    out.push(format!("{name}: {a} mm εr {ea} planned, {b} mm εr {eb} read back"));
                }
            }
            _ => out.push("the layer order differs".into()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_layers_to_four_with_the_preset() {
        let current = Stackup::default_two_layer();
        let (t, changes, findings) = plan_stackup(
            &current,
            None,
            &StackupRequest {
                copper_layers: Some(4),
                finish: Some("ENIG".into()),
                target_thickness_mm: Some(1.6),
                ..Default::default()
            },
        );
        assert_eq!(t.stackup.copper_layers(), ["F.Cu", "In1.Cu", "In2.Cu", "B.Cu"]);
        assert!(
            (t.stackup.thickness_mm() - 1.6).abs() < 0.05,
            "{}",
            t.stackup.thickness_mm()
        );
        assert!(changes.iter().any(|c| c.what == "2 copper layers to 4"), "{changes:?}");
        assert!(changes.iter().any(|c| c.layer == "finish"));
        let codes: Vec<&str> = findings.iter().map(|f| f.code).collect();
        assert_eq!(codes, ["STACKUP_CHECK_WITH_FAB"], "symmetric and the right thickness");
        let w = widths_50_ohm(&t.stackup);
        assert!(w[0].1.unwrap() < 0.5 && w[1].1.unwrap() < w[0].1.unwrap(), "{w:?}");
    }

    #[test]
    fn edits_are_checked() {
        let current = preset(Preset::FourLayer1_6);
        let (t, _, findings) = plan_stackup(
            &current,
            None,
            &StackupRequest {
                outer_copper_oz: Some(2.0),
                dielectrics: vec![
                    DielectricChange {
                        index: 0,
                        thickness_mm: Some(0.1),
                        ..Default::default()
                    },
                    DielectricChange {
                        index: 7,
                        thickness_mm: Some(0.1),
                        ..Default::default()
                    },
                    DielectricChange {
                        index: 1,
                        epsilon_r: Some(40.0),
                        ..Default::default()
                    },
                ],
                copper_layers: Some(3),
                ..Default::default()
            },
        );
        let codes: Vec<&str> = findings.iter().map(|f| f.code).collect();
        for c in [
            "STACKUP_NO_DIELECTRIC",
            "STACKUP_EPSILON",
            "STACKUP_NOT_SYMMETRIC",
            "STACKUP_LAYER_COUNT",
        ] {
            assert!(codes.contains(&c), "{c}: {codes:?}");
        }
        assert!(
            matches!(t.stackup.layers[0], StackLayer::Copper { thickness_mm, .. } if (thickness_mm - 0.07).abs() < 1e-9)
        );
        assert!(verify_stackup(&t.stackup, &t.stackup).is_empty());
        assert!(!verify_stackup(&t.stackup, &current).is_empty());
    }
}
