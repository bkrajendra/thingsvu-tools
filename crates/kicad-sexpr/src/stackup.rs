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

#[cfg(test)]
mod tests {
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
