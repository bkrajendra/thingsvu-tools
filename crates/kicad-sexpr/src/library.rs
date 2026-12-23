// SPDX-License-Identifier: GPL-3.0-or-later
//! Writing parts into a project library (Phase 18): a symbol taken from a library file, renamed
//! and given its fields; a footprint renamed and pointed at its 3D model; both added to the
//! project's library files; and the library tables that make KiCad find them. Every edit is to
//! the text, so the rest of each file stays as it was.

use std::collections::{BTreeMap, BTreeSet};

use kicad_domain::library_import::{FootprintFacts, PadFacts, SymbolFacts};
use kicad_domain::LibraryId;

use crate::node::{parse, quote, Node};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LibError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0} is already in the library; pass replace to change it")]
    Exists(String),
}

fn bad(m: impl Into<String>) -> LibError {
    LibError::Invalid(m.into())
}

/// The symbols a library text holds, by name.
pub fn symbol_names(lib_text: &str) -> Result<Vec<String>, LibError> {
    let root = parse(lib_text).map_err(|e| bad(e.to_string()))?;
    if root.head() != Some("kicad_symbol_lib") {
        return Err(bad("not a symbol library: expected (kicad_symbol_lib …)"));
    }
    Ok(root
        .children("symbol")
        .filter_map(|s| s.arg_text(0).map(str::to_owned))
        .collect())
}

/// One symbol from a library text, renamed to `new_name` (its units too) and with `fields` set:
/// a field it has gets the new text, one it lacks is added (hidden when the flag says so).
/// Returns the symbol's text, ready to go into a library, and what the checks need.
pub fn prepare_symbol(
    lib_text: &str,
    pick: Option<&str>,
    new_name: &str,
    fields: &[(String, String, bool)],
    pin_types: &BTreeMap<String, String>,
) -> Result<(String, SymbolFacts), LibError> {
    let names = symbol_names(lib_text)?;
    let old = match pick {
        Some(p) => names
            .iter()
            .find(|n| *n == p)
            .cloned()
            .ok_or_else(|| bad(format!("the library has no symbol {p}; it has {}", names.join(", "))))?,
        None => match names.as_slice() {
            [one] => one.clone(),
            [] => return Err(bad("the library has no symbol")),
            many => {
                return Err(bad(format!(
                    "the library has {} symbols ({}); say which with symbol_name",
                    many.len(),
                    many.join(", ")
                )))
            }
        },
    };
    let root = parse(lib_text).map_err(|e| bad(e.to_string()))?;
    let node = root
        .children("symbol")
        .find(|s| s.arg_text(0) == Some(old.as_str()))
        .expect("listed above");
    if node.child("extends").is_some() {
        return Err(bad(format!(
            "{old} extends another symbol; import the symbol it extends"
        )));
    }
    let mut text = lib_text[node.span.clone()].to_owned();
    text = text
        .replace(
            &format!("(symbol {}", quote(&old)),
            &format!("(symbol {}", quote(new_name)),
        )
        .replace(&format!("(symbol \"{old}_"), &format!("(symbol \"{new_name}_"));
    // Fields, set or added.
    let parsed = parse(&text).map_err(|e| bad(e.to_string()))?;
    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    let mut added = String::new();
    for (name, value, hidden) in fields {
        match parsed.children("property").find(|p| p.arg_text(0) == Some(name.as_str())) {
            Some(p) => {
                if let Some(v) = p.arg(1) {
                    edits.push((v.span.clone(), quote(value)));
                }
            }
            None => added.push_str(&format!(
                "\n\t\t(property {} {}\n\t\t\t(at 0 0 0)\n{}\t\t\t(effects\n\t\t\t\t(font\n\t\t\t\t\t(size 1.27 1.27)\n\t\t\t\t)\n\t\t\t)\n\t\t)",
                quote(name),
                quote(value),
                if *hidden { "\t\t\t(hide yes)\n" } else { "" }
            )),
        }
    }
    if !added.is_empty() {
        let at = parsed
            .children("property")
            .last()
            .map(|p| p.span.end)
            .unwrap_or(parsed.span.end - 1);
        edits.push((at..at, added));
    }
    edits.extend(pin_type_edits(&parsed, pin_types)?);
    edits.sort_by_key(|e| std::cmp::Reverse(e.0.start));
    for (range, t) in edits {
        text.replace_range(range, &t);
    }
    let final_node = parse(&text).map_err(|e| bad(e.to_string()))?;
    let id = LibraryId::parse(&format!("lib:{new_name}")).map_err(|e| bad(e.to_string()))?;
    let described = crate::sym::describe(&id, &final_node);
    let facts = SymbolFacts {
        name: new_name.to_owned(),
        pins: described
            .pins
            .iter()
            .map(|p| (p.number.clone(), p.name.clone(), p.electrical_type.clone()))
            .collect(),
        properties: final_node
            .children("property")
            .filter_map(|p| Some((p.arg_text(0)?.to_owned(), p.arg_text(1).unwrap_or_default().to_owned())))
            .collect(),
        units: described.unit_count,
    };
    Ok((text, facts))
}

/// The electrical types a pin can have, as symbol libraries write them.
pub const PIN_TYPES: [&str; 12] = [
    "input",
    "output",
    "bidirectional",
    "tri_state",
    "passive",
    "free",
    "unspecified",
    "power_in",
    "power_out",
    "open_collector",
    "open_emitter",
    "no_connect",
];

/// Sets the electrical type of the pins named by number or, failing that, by name (every pin of
/// that name). A pin named both ways takes the type given for its number.
fn pin_type_edits(
    symbol: &Node,
    pin_types: &BTreeMap<String, String>,
) -> Result<Vec<(std::ops::Range<usize>, String)>, LibError> {
    if pin_types.is_empty() {
        return Ok(vec![]);
    }
    fn pins<'a>(node: &'a Node, out: &mut Vec<&'a Node>) {
        out.extend(node.children("pin"));
        node.children("symbol").for_each(|unit| pins(unit, out));
    }
    let mut all = Vec::new();
    pins(symbol, &mut all);
    let text_of = |pin: &Node, what: &str| {
        pin.child(what)
            .and_then(|n| n.arg_text(0))
            .unwrap_or_default()
            .to_owned()
    };
    let mut types = BTreeMap::new();
    for (pin, wanted) in pin_types {
        let word = wanted.trim().to_ascii_lowercase().replace([' ', '-'], "_");
        if !PIN_TYPES.contains(&word.as_str()) {
            return Err(bad(format!(
                "pin {pin}: '{wanted}' is not a pin type; use one of {}",
                PIN_TYPES.join(", ")
            )));
        }
        if !all
            .iter()
            .any(|p| text_of(p, "number") == *pin || text_of(p, "name") == *pin)
        {
            let known: Vec<String> = all
                .iter()
                .map(|p| format!("{} ({})", text_of(p, "number"), text_of(p, "name")))
                .collect();
            return Err(bad(format!("the symbol has no pin {pin}; it has {}", known.join(", "))));
        }
        types.insert(pin.as_str(), word);
    }
    Ok(all
        .into_iter()
        .filter_map(|p| {
            let word = types
                .get(text_of(p, "number").as_str())
                .or_else(|| types.get(text_of(p, "name").as_str()))?;
            Some((p.arg(0)?.span.clone(), word.clone()))
        })
        .collect())
}

/// The library file with `symbol_text` added (or put in place of the symbol of the same name
/// with `replace`). A missing library starts as an empty one in the format of `version`.
pub fn upsert_symbol(
    library: Option<&str>,
    symbol_text: &str,
    name: &str,
    replace: bool,
    version: &str,
) -> Result<String, LibError> {
    let Some(lib) = library else {
        return Ok(format!(
            "(kicad_symbol_lib\n\t(version {version})\n\t(generator \"thingsvu-tools\")\n\t{}\n)\n",
            indent(symbol_text)
        ));
    };
    let root = parse(lib).map_err(|e| bad(e.to_string()))?;
    if root.head() != Some("kicad_symbol_lib") {
        return Err(bad("the project library is not a symbol library"));
    }
    let mut out = lib.to_owned();
    match root.children("symbol").find(|s| s.arg_text(0) == Some(name)) {
        Some(existing) if replace => out.replace_range(existing.span.clone(), symbol_text.trim()),
        Some(_) => return Err(LibError::Exists(format!("symbol {name}"))),
        None => {
            let close = root.span.end - 1;
            out.insert_str(close, &format!("\t{}\n", indent(symbol_text)));
        }
    }
    Ok(out)
}

fn indent(text: &str) -> String {
    text.trim().to_owned()
}

/// The footprint in a text that KiCad wrote for one footprint. KiCad 10.99 and later can write a
/// `(kicad_footprint_lib … (footprint …))` wrapper where older versions wrote the bare
/// `(footprint …)`; the first footprint inside the wrapper is returned. Any other text comes back
/// unchanged.
pub fn unwrap_footprint(text: &str) -> String {
    let Ok(root) = parse(text) else {
        return text.to_owned();
    };
    if root.head() != Some("kicad_footprint_lib") {
        return text.to_owned();
    }
    let span = root.children("footprint").next().map(|fp| fp.span.clone());
    match span {
        Some(span) => text[span].to_owned(),
        None => text.to_owned(),
    }
}

/// The library format version a library text carries.
pub fn version_of(text: &str) -> Option<String> {
    parse(text).ok()?.child_text("version").map(str::to_owned)
}

/// A footprint text renamed to `new_name` and pointed at `model` (any 3D models it named before
/// are dropped, since their files are not there). Returns the text and what the checks need.
pub fn prepare_footprint(
    text: &str,
    new_name: &str,
    model: Option<&str>,
) -> Result<(String, FootprintFacts), LibError> {
    let root = parse(text).map_err(|e| bad(e.to_string()))?;
    if !matches!(root.head(), Some("footprint") | Some("module")) {
        return Err(bad(format!(
            "not a footprint: expected (footprint …), found ({} …)",
            root.head().unwrap_or("?")
        )));
    }
    let name_node = root.arg(0).ok_or_else(|| bad("a footprint without a name"))?;
    let mut edits: Vec<(std::ops::Range<usize>, String)> = vec![(name_node.span.clone(), quote(new_name))];
    for m in root.children("model") {
        let mut start = m.span.start;
        if let Some(nl) = text[..start].rfind('\n') {
            if text[nl + 1..start].chars().all(|c| c == ' ' || c == '\t') {
                start = nl;
            }
        }
        edits.push((start..m.span.end, String::new()));
    }
    if let Some(path) = model {
        let close = root.span.end - 1;
        edits.push((
            close..close,
            format!(
                "\t(model {}\n\t\t(offset\n\t\t\t(xyz 0 0 0)\n\t\t)\n\t\t(scale\n\t\t\t(xyz 1 1 1)\n\t\t)\n\t\t(rotate\n\t\t\t(xyz 0 0 0)\n\t\t)\n\t)\n",
                quote(path)
            ),
        ));
    }
    edits.sort_by_key(|e| std::cmp::Reverse((e.0.start, e.0.end)));
    let mut out = text.to_owned();
    for (range, t) in edits {
        out.replace_range(range, &t);
    }
    let facts = footprint_facts(&out, new_name)?;
    Ok((out, facts))
}

/// What the checks need from a footprint text.
pub fn footprint_facts(text: &str, name: &str) -> Result<FootprintFacts, LibError> {
    let info = crate::fp::parse_footprint(name, text).map_err(|e| bad(e.to_string()))?;
    let root = parse(text).map_err(|e| bad(e.to_string()))?;
    let mut layers = BTreeSet::new();
    collect_layers(&root, &mut layers);
    let drills: BTreeMap<String, Option<i64>> = root
        .children("pad")
        .filter_map(|p| {
            let d = p.child("drill").and_then(|d| {
                d.items()
                    .iter()
                    .skip(1)
                    .find_map(|n| n.text().and_then(|t| t.parse::<f64>().ok()))
                    .map(|mm| (mm * 1e6).round() as i64)
            });
            Some((p.arg_text(0)?.to_owned(), d))
        })
        .collect();
    Ok(FootprintFacts {
        name: name.to_owned(),
        pads: info
            .pads
            .iter()
            .map(|p| PadFacts {
                number: p.number.clone(),
                kind: p.kind.clone(),
                size_nm: (p.size.0 .0, p.size.1 .0),
                drill_nm: drills.get(&p.number).copied().flatten(),
            })
            .collect(),
        courtyard: info.courtyard,
        layers,
        models: root
            .children("model")
            .filter_map(|m| m.arg_text(0).map(str::to_owned))
            .collect(),
    })
}

fn collect_layers(node: &Node, out: &mut BTreeSet<String>) {
    for item in node.items() {
        if matches!(item.head(), Some("layer") | Some("layers")) {
            for l in item.items().iter().skip(1).filter_map(Node::text) {
                out.insert(l.to_owned());
            }
        } else if item.is_list() && item.head() != Some("pad") {
            collect_layers(item, out);
        }
    }
}

/// A library table (`sym_lib_table` or `fp_lib_table`) with an entry `name` → `uri`; an entry of
/// that name already there is kept as it is. A missing table starts empty.
pub fn upsert_lib_table(existing: Option<&str>, head: &str, name: &str, uri: &str) -> Result<String, LibError> {
    let line = format!(
        "  (lib (name {})(type \"KiCad\")(uri {})(options \"\")(descr \"Parts imported by thingsvu-tools\"))\n",
        quote(name),
        quote(uri)
    );
    let Some(text) = existing else {
        return Ok(format!("({head}\n  (version 7)\n{line})\n"));
    };
    let root = parse(text).map_err(|e| bad(e.to_string()))?;
    if root.head() != Some(head) {
        return Err(bad(format!("not a library table: expected ({head} …)")));
    }
    if root.children("lib").any(|l| l.child_text("name") == Some(name)) {
        return Ok(text.to_owned());
    }
    let mut out = text.to_owned();
    let close = root.span.end - 1;
    let before = &out[..close];
    let at = match before.rfind('\n') {
        Some(nl) if before[nl + 1..].trim().is_empty() => nl + 1,
        _ => close,
    };
    out.insert_str(at, &line);
    Ok(out)
}

/// The entry `name` of a library table, if there is one: its URI.
pub fn table_uri(text: &str, name: &str) -> Option<String> {
    let root = parse(text).ok()?;
    let uri = root
        .children("lib")
        .find(|l| l.child_text("name") == Some(name))
        .and_then(|l| l.child_text("uri").map(str::to_owned));
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_footprint_lib_wrapper_is_unwrapped() {
        let wrapped = "(kicad_footprint_lib (version 20260101) (generator \"kicad-cli\")\n  (footprint \"X\" (layer \"F.Cu\") (pad \"1\" smd rect (at 0 0) (size 1 1) (layers \"F.Cu\")))\n)";
        let fp = unwrap_footprint(wrapped);
        assert!(fp.starts_with("(footprint \"X\""));
        assert!(prepare_footprint(wrapped, "Y", None).is_err());
        assert!(prepare_footprint(&fp, "Y", None).is_ok());
        assert_eq!(unwrap_footprint("(footprint \"Z\")"), "(footprint \"Z\")");
    }

    const SYM: &str = "(kicad_symbol_lib (version 20211014) (generator test)
  (symbol \"VENDOR-LDO\" (in_bom yes) (on_board yes)
    (property \"Reference\" \"IC\" (at 0 5 0) (effects (font (size 1.27 1.27))))
    (property \"Value\" \"VENDOR-LDO\" (at 0 -5 0) (effects (font (size 1.27 1.27))))
    (property \"Footprint\" \"VENDOR_SOT\" (at 0 0 0) (effects (font (size 1.27 1.27)) hide))
    (symbol \"VENDOR-LDO_0_1\" (rectangle (start -5 2) (end 5 -2) (stroke (width 0.254) (type default)) (fill (type background))))
    (symbol \"VENDOR-LDO_1_1\"
      (pin power_in line (at -7.62 0 0) (length 2.54) (name \"VIN\" (effects (font (size 1.27 1.27)))) (number \"1\" (effects (font (size 1.27 1.27)))))
      (pin power_out line (at 7.62 0 180) (length 2.54) (name \"VOUT\" (effects (font (size 1.27 1.27)))) (number \"2\" (effects (font (size 1.27 1.27))))))
  )
)
";

    const FP: &str = "(footprint \"VENDOR_SOT\" (layer \"F.Cu\")
  (fp_line (start -1 -1) (end 1 -1) (layer \"F.CrtYd\") (width 0.05))
  (fp_line (start 1 1) (end -1 1) (layer \"F.CrtYd\") (width 0.05))
  (fp_line (start -0.5 -0.5) (end 0.5 -0.5) (layer \"F.Fab\") (width 0.1))
  (pad \"1\" smd rect (at -1 0) (size 0.6 1) (layers \"F.Cu\" \"F.Paste\" \"F.Mask\"))
  (pad \"2\" thru_hole circle (at 1 0) (size 1.5 1.5) (drill 0.8) (layers \"*.Cu\" \"*.Mask\"))
  (model \"VENDOR.stp\" (offset (xyz 0 0 0)) (scale (xyz 1 1 1)) (rotate (xyz 0 0 0)))
)
";

    #[test]
    fn a_symbol_is_renamed_with_its_units_and_given_fields() {
        let fields = vec![
            ("Footprint".to_owned(), "thingsvu:LDO_SOT".to_owned(), true),
            ("MPN".to_owned(), "LDO-123".to_owned(), true),
        ];
        let (text, facts) = prepare_symbol(SYM, None, "LDO-123", &fields, &BTreeMap::new()).unwrap();
        assert!(text.starts_with("(symbol \"LDO-123\""), "{text}");
        assert!(text.contains("(symbol \"LDO-123_1_1\""), "{text}");
        assert!(!text.contains("VENDOR-LDO_"), "{text}");
        assert_eq!(facts.properties["Footprint"], "thingsvu:LDO_SOT");
        assert_eq!(facts.properties["MPN"], "LDO-123");
        assert_eq!(facts.pins.len(), 2);
        let lib = upsert_symbol(None, &text, "LDO-123", false, "20261015").unwrap();
        assert_eq!(symbol_names(&lib).unwrap(), ["LDO-123"]);
        assert!(matches!(
            upsert_symbol(Some(&lib), &text, "LDO-123", false, "x"),
            Err(LibError::Exists(_))
        ));
        let again = upsert_symbol(Some(&lib), &text, "LDO-123", true, "x").unwrap();
        assert_eq!(symbol_names(&again).unwrap(), ["LDO-123"]);
        let (other, _) = prepare_symbol(SYM, None, "LDO-456", &[], &BTreeMap::new()).unwrap();
        let two = upsert_symbol(Some(&lib), &other, "LDO-456", false, "x").unwrap();
        assert_eq!(symbol_names(&two).unwrap(), ["LDO-123", "LDO-456"]);
    }

    #[test]
    fn pins_are_given_types_by_number_or_name() {
        let vendor = SYM
            .replace("pin power_in", "pin passive")
            .replace("pin power_out", "pin passive");
        let types = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            list.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect()
        };
        let set = |list: &[(&str, &str)]| prepare_symbol(&vendor, None, "LDO", &[], &types(list));
        let (_, facts) = set(&[("VIN", "power_in"), ("2", "Power out")]).unwrap();
        let got: Vec<_> = facts.pins.iter().map(|p| (p.0.as_str(), p.2.as_str())).collect();
        assert_eq!(got, [("1", "power_in"), ("2", "power_out")]);
        // A number wins over a name.
        let (_, facts) = set(&[("VIN", "input"), ("1", "power_in")]).unwrap();
        assert_eq!(facts.pins[0].2, "power_in");
        assert!(set(&[("9", "input")]).unwrap_err().to_string().contains("no pin 9"));
        assert!(set(&[("1", "supply")])
            .unwrap_err()
            .to_string()
            .contains("not a pin type"));
    }

    #[test]
    fn a_footprint_is_renamed_and_pointed_at_its_model() {
        let (text, facts) =
            prepare_footprint(FP, "LDO_SOT", Some("${KIPRJMOD}/libraries/thingsvu.3dshapes/LDO.wrl")).unwrap();
        assert!(text.starts_with("(footprint \"LDO_SOT\""), "{text}");
        assert!(!text.contains("VENDOR.stp"), "{text}");
        assert_eq!(facts.models, ["${KIPRJMOD}/libraries/thingsvu.3dshapes/LDO.wrl"]);
        assert_eq!(facts.pads.len(), 2);
        assert_eq!(facts.pads[1].drill_nm, Some(800_000));
        assert!(facts.layers.contains("F.Fab") && facts.layers.contains("F.CrtYd"));
        assert!(facts.courtyard.is_some());
    }

    #[test]
    fn tables_gain_an_entry_once() {
        let t = upsert_lib_table(
            None,
            "sym_lib_table",
            "thingsvu",
            "${KIPRJMOD}/libraries/thingsvu.kicad_sym",
        )
        .unwrap();
        assert_eq!(
            table_uri(&t, "thingsvu").as_deref(),
            Some("${KIPRJMOD}/libraries/thingsvu.kicad_sym")
        );
        assert_eq!(
            upsert_lib_table(Some(&t), "sym_lib_table", "thingsvu", "other").unwrap(),
            t
        );
        let mine = "(sym_lib_table\n  (version 7)\n  (lib (name \"mine\")(type \"KiCad\")(uri \"x\")(options \"\")(descr \"\"))\n)\n";
        let both = upsert_lib_table(Some(mine), "sym_lib_table", "thingsvu", "y").unwrap();
        assert!(both.starts_with(mine.trim_end_matches(")\n")), "{both}");
        assert!(table_uri(&both, "mine").is_some() && table_uri(&both, "thingsvu").is_some());
    }
}
