// SPDX-License-Identifier: GPL-3.0-or-later
//! The type of each copper layer (Phase 26, P7), as the `.kicad_pcb` file keeps it:
//! `(layers (0 "F.Cu" signal) (4 "In1.Cu" power) …)`. KiCad's API has no field for it.

use std::collections::BTreeMap;

use crate::node::{parse, Node};

const COPPER_TYPES: [&str; 4] = ["signal", "power", "mixed", "jumper"];

/// The copper layers' entries: name, type, and the node of the type.
fn entries(root: &Node) -> Vec<(&str, &Node)> {
    let Some(layers) = root.child("layers") else {
        return vec![];
    };
    layers
        .items()
        .iter()
        .filter(|l| l.is_list() && l.head().is_some_and(|h| h.parse::<i64>().is_ok()))
        .filter_map(|l| {
            let kind = l.items().get(2)?;
            COPPER_TYPES.contains(&l.arg_text(1)?).then_some((l.arg_text(0)?, kind))
        })
        .collect()
}

/// Copper layer → its type.
pub fn read_layer_types(text: &str) -> Result<BTreeMap<String, String>, String> {
    let root = parse(text).map_err(|e| e.to_string())?;
    Ok(entries(&root)
        .into_iter()
        .map(|(name, kind)| (name.to_owned(), kind.text().unwrap_or_default().to_owned()))
        .collect())
}

/// The text with the named layers' types replaced and every other byte as it was.
pub fn write_layer_types(text: &str, types: &BTreeMap<String, String>) -> Result<String, String> {
    let root = parse(text).map_err(|e| e.to_string())?;
    let entries = entries(&root);
    let mut edits = Vec::new();
    for (layer, kind) in types {
        if !COPPER_TYPES.contains(&kind.as_str()) {
            return Err(format!("{kind} is not a copper layer type"));
        }
        let (_, node) = entries
            .iter()
            .find(|(name, _)| name == layer)
            .ok_or_else(|| format!("the board file has no copper layer {layer}"))?;
        edits.push((node.span.clone(), kind));
    }
    edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut out = text.to_owned();
    for (span, kind) in edits {
        out.replace_range(span, kind);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD: &str = "(kicad_pcb (version 20260101)\r\n\t(layers\r\n\t\t(0 \"F.Cu\" signal)\r\n\t\t(4 \"In1.Cu\" signal \"GND plane\")\r\n\t\t(6 \"In2.Cu\" power)\r\n\t\t(2 \"B.Cu\" signal)\r\n\t\t(5 \"F.SilkS\" user \"F.Silkscreen\")\r\n\t)\r\n)\r\n";

    #[test]
    fn only_the_type_changes() {
        let types = read_layer_types(BOARD).unwrap();
        assert_eq!(types.len(), 4);
        assert_eq!(types["In2.Cu"], "power");
        let ask = BTreeMap::from([
            ("In1.Cu".to_owned(), "power".to_owned()),
            ("In2.Cu".to_owned(), "mixed".to_owned()),
        ]);
        let out = write_layer_types(BOARD, &ask).unwrap();
        assert_eq!(
            out,
            BOARD
                .replace("\"In1.Cu\" signal", "\"In1.Cu\" power")
                .replace("\"In2.Cu\" power", "\"In2.Cu\" mixed")
        );
        for (layer, kind) in [("F.SilkS", "power"), ("In9.Cu", "power"), ("F.Cu", "user")] {
            let ask = BTreeMap::from([(layer.to_owned(), kind.to_owned())]);
            assert!(write_layer_types(BOARD, &ask).is_err(), "{layer} {kind}");
        }
    }
}
