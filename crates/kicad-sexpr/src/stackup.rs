// SPDX-License-Identifier: GPL-3.0-or-later
//! The board's stackup as the `.kicad_pcb` file keeps it (`(setup (stackup (layer …) …))`), for
//! impedance in file sessions (Phase 16.2). Mask, paste, and silkscreen layers are left out. A
//! dielectric made of sublayers (`addsublayer`) is one layer here: its thicknesses summed and its
//! εr weighted by thickness.

use kicad_domain::impedance::{StackLayer, Stackup};

use crate::node::{parse, Node};

fn dielectric(layer: &Node, name: &str) -> StackLayer {
    // Sublayers repeat thickness, material, epsilon_r, and loss_tangent after `addsublayer`; the
    // values are read in order and paired up.
    let values = |key: &str| -> Vec<f64> { layer.children(key).filter_map(|n| n.arg_f64(0)).collect() };
    let thickness = values("thickness");
    let er = values("epsilon_r");
    let loss = values("loss_tangent");
    let total: f64 = thickness.iter().sum();
    let weighted = |v: &[f64], default: f64| -> f64 {
        if total <= 0.0 {
            return v.first().copied().unwrap_or(default);
        }
        thickness
            .iter()
            .enumerate()
            .map(|(i, t)| t * v.get(i).or(v.last()).copied().unwrap_or(default))
            .sum::<f64>()
            / total
    };
    StackLayer::Dielectric {
        name: name.to_owned(),
        thickness_mm: total,
        epsilon_r: weighted(&er, 4.5),
        loss_tangent: weighted(&loss, 0.02),
        material: layer.child_text("material").unwrap_or("").to_owned(),
    }
}

/// The stackup from a board file's text; none when the file names no stackup (or no copper in it).
pub fn read_stackup(text: &str) -> Option<Stackup> {
    let root = parse(text).ok()?;
    let stackup = root.child("setup")?.child("stackup")?;
    let mut layers = Vec::new();
    for layer in stackup.children("layer") {
        let name = layer.arg_text(0).unwrap_or("");
        match layer.child_text("type").unwrap_or("") {
            "copper" => layers.push(StackLayer::Copper {
                name: name.to_owned(),
                thickness_mm: layer.child_f64("thickness").unwrap_or(0.035),
            }),
            "core" | "prepreg" | "dielectric" => layers.push(dielectric(layer, name)),
            _ => {}
        }
    }
    layers
        .iter()
        .any(|l| matches!(l, StackLayer::Copper { .. }))
        .then_some(Stackup {
            layers,
            source: "board",
        })
}

/// The copper finish a board file names (`(copper_finish "ENIG")`), if any.
pub fn read_finish(text: &str) -> Option<String> {
    let root = parse(text).ok()?;
    let finish = root
        .child("setup")?
        .child("stackup")?
        .child_text("copper_finish")
        .map(str::to_owned);
    finish
}

/// The board text with `stackup` written into `(setup …)` (Phase 19.2): an existing stackup is
/// replaced, otherwise one is added as the first item of `setup`. Outer copper gets the mask,
/// paste, and silkscreen layers KiCad writes; dielectrics next to the outer copper are prepregs and
/// the others cores, as KiCad names them.
pub fn write_stackup(text: &str, stackup: &Stackup, finish: Option<&str>) -> Result<String, String> {
    let root = parse(text).map_err(|e| e.to_string())?;
    let setup = root.child("setup").ok_or("the board file has no setup section")?;
    let mut lines = vec![
        "(stackup".to_owned(),
        "			(layer \"F.SilkS\" (type \"Top Silk Screen\"))".to_owned(),
        "			(layer \"F.Paste\" (type \"Top Solder Paste\"))".to_owned(),
        "			(layer \"F.Mask\" (type \"Top Solder Mask\") (thickness 0.01))".to_owned(),
    ];
    let dielectrics = stackup
        .layers
        .iter()
        .filter(|l| matches!(l, StackLayer::Dielectric { .. }))
        .count();
    let mut k = 0;
    for l in &stackup.layers {
        match l {
            StackLayer::Copper { name, thickness_mm } => {
                lines.push(format!(
                    "			(layer {} (type \"copper\") (thickness {}))",
                    crate::quote(name),
                    fmt(*thickness_mm)
                ));
            }
            StackLayer::Dielectric {
                thickness_mm,
                epsilon_r,
                loss_tangent,
                material,
                ..
            } => {
                k += 1;
                let kind = if dielectrics > 1 && (k == 1 || k == dielectrics) {
                    "prepreg"
                } else {
                    "core"
                };
                lines.push(format!(
                    "			(layer \"dielectric {k}\" (type \"{kind}\") (thickness {}) (material {}) (epsilon_r {}) (loss_tangent {}))",
                    fmt(*thickness_mm),
                    crate::quote(if material.is_empty() { "FR4" } else { material }),
                    fmt(*epsilon_r),
                    fmt(*loss_tangent)
                ));
            }
        }
    }
    lines.push("			(layer \"B.Mask\" (type \"Bottom Solder Mask\") (thickness 0.01))".to_owned());
    lines.push("			(layer \"B.Paste\" (type \"Bottom Solder Paste\"))".to_owned());
    lines.push("			(layer \"B.SilkS\" (type \"Bottom Silk Screen\"))".to_owned());
    if let Some(f) = finish {
        lines.push(format!("			(copper_finish {})", crate::quote(f)));
    }
    lines.push("			(dielectric_constraints no)".to_owned());
    lines.push("		)".to_owned());
    let block = lines.join(
        "
",
    );
    let mut out = text.to_owned();
    match setup.child("stackup") {
        Some(old) => out.replace_range(old.span.clone(), &block),
        None => {
            let at = setup.span.start + "(setup".len();
            out.insert_str(
                at,
                &format!(
                    "
		{block}"
                ),
            );
        }
    }
    Ok(out)
}

fn fmt(v: f64) -> String {
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_written_stackup_reads_back() {
        let four = kicad_domain::stackup_edit::preset(kicad_domain::stackup_edit::Preset::FourLayer1_6);
        let board = "(kicad_pcb (version 20261018)
	(setup
		(pad_to_mask_clearance 0)
	)
)
";
        let written = write_stackup(board, &four, Some("ENIG")).unwrap();
        let read = read_stackup(&written).unwrap();
        assert!(
            kicad_domain::stackup_edit::verify_stackup(&four, &read).is_empty(),
            "{written}"
        );
        assert_eq!(read_finish(&written).as_deref(), Some("ENIG"));
        assert!(written.contains("(pad_to_mask_clearance 0)"));
        let two = kicad_domain::impedance::Stackup::default_two_layer();
        let again = write_stackup(&written, &two, None).unwrap();
        assert_eq!(again.matches("(stackup").count(), 1);
        assert!(kicad_domain::stackup_edit::verify_stackup(&two, &read_stackup(&again).unwrap()).is_empty());
    }
    use super::*;

    const BOARD: &str = r#"(kicad_pcb (version 20240108)
  (setup
    (stackup
      (layer "F.SilkS" (type "Top Silk Screen"))
      (layer "F.Mask" (type "Top Solder Mask") (thickness 0.01))
      (layer "F.Cu" (type "copper") (thickness 0.035))
      (layer "dielectric 1" (type "prepreg") (thickness 0.0994) (material "2116") (epsilon_r 4.45) (loss_tangent 0.02))
      (layer "In1.Cu" (type "copper") (thickness 0.0152))
      (layer "dielectric 2" (type "core") (thickness 0.4) (material "FR4") (epsilon_r 4.6) (loss_tangent 0.02)
        addsublayer (thickness 0.1) (material "FR4") (epsilon_r 4.1) (loss_tangent 0.01))
      (layer "B.Cu" (type "copper") (thickness 0.035))
      (layer "B.Mask" (type "Bottom Solder Mask") (thickness 0.01))
    )
  )
)"#;

    #[test]
    fn the_file_stackup_is_read() {
        let s = read_stackup(BOARD).unwrap();
        assert_eq!(s.copper_layers(), ["F.Cu", "In1.Cu", "B.Cu"]);
        assert_eq!(s.layers.len(), 5);
        let StackLayer::Dielectric {
            thickness_mm,
            epsilon_r,
            ..
        } = &s.layers[3]
        else {
            panic!("{:?}", s.layers[3])
        };
        assert!((thickness_mm - 0.5).abs() < 1e-9);
        assert!((epsilon_r - (0.4 * 4.6 + 0.1 * 4.1) / 0.5).abs() < 1e-9);
        assert_eq!(s.copper_thickness_mm("In1.Cu"), Some(0.0152));
    }

    #[test]
    fn no_stackup_is_none() {
        assert!(read_stackup("(kicad_pcb (version 1) (setup))").is_none());
    }
}
