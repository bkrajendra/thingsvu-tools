// SPDX-License-Identifier: GPL-3.0-or-later
//! Custom DRC rules in a `.kicad_dru` file (Phase 19.3): read into the rules the tools model, and
//! edited by rule name, so rules the tools do not model (disallow, assertions, other constraints)
//! stay byte for byte.

use kicad_domain::rules::{ConstraintKind, CustomRule, RuleConstraint};

use crate::node::{parse, quote, Node};

/// `50mm`, `0.2 mm`, `10mil`, `1in`, or a bare number (mm, or a count) as nm or a count.
fn value(text: &str, count: bool) -> Option<i64> {
    let t = text.trim();
    let (num, unit) = match t.find(|c: char| c.is_ascii_alphabetic()) {
        Some(i) => (&t[..i], t[i..].trim()),
        None => (t, ""),
    };
    let n: f64 = num.trim().parse().ok()?;
    if count {
        return Some(n.round() as i64);
    }
    let mm = match unit {
        "" | "mm" => n,
        "mil" | "mils" => n * 0.0254,
        "in" => n * 25.4,
        "um" => n / 1000.0,
        _ => return None,
    };
    Some((mm * 1e6).round() as i64)
}

fn values(c: &Node, count: bool) -> (Option<i64>, Option<i64>, Option<i64>) {
    let get = |k: &str| {
        c.child(k).and_then(|n| {
            let joined: Vec<&str> = n.items().iter().skip(1).filter_map(Node::text).collect();
            value(&joined.join(""), count)
        })
    };
    (get("min"), get("opt"), get("max"))
}

/// The rules of a `.kicad_dru` text, with the constraints the tools model (others are left out of
/// the rule; the rule is still listed).
pub fn parse_dru(text: &str) -> Result<Vec<CustomRule>, String> {
    let root = parse(&format!("(dru\n{text}\n)")).map_err(|e| e.to_string())?;
    Ok(root
        .children("rule")
        .filter_map(|r| {
            let name = r.arg_text(0)?.to_owned();
            let constraints = r
                .children("constraint")
                .filter_map(|c| {
                    let kind = ConstraintKind::from_keyword(c.arg_text(0)?)?;
                    let (min, opt, max) = values(c, kind.is_count());
                    Some(RuleConstraint { kind, min, opt, max })
                })
                .collect();
            Some(CustomRule {
                name,
                condition: r.child_text("condition").unwrap_or_default().to_owned(),
                layer: r.child("layer").and_then(|l| l.arg_text(0)).map(str::to_owned),
                constraints,
                severity: r.child_text("severity").map(str::to_owned),
            })
        })
        .collect())
}

fn mm(nm: i64) -> String {
    let s = format!("{:.6}", nm as f64 / 1e6);
    format!("{}mm", s.trim_end_matches('0').trim_end_matches('.'))
}

/// A rule as KiCad writes it.
pub fn rule_text(r: &CustomRule) -> String {
    let mut out = format!("(rule {}\n", quote(&r.name));
    if let Some(l) = &r.layer {
        let l = if l == "outer" || l == "inner" {
            l.clone()
        } else {
            quote(l)
        };
        out.push_str(&format!("\t(layer {l})\n"));
    }
    if !r.condition.is_empty() {
        out.push_str(&format!("\t(condition {})\n", quote(&r.condition)));
    }
    for c in &r.constraints {
        let v = |x: i64| if c.kind.is_count() { x.to_string() } else { mm(x) };
        let mut parts = String::new();
        if let Some(x) = c.min {
            parts.push_str(&format!(" (min {})", v(x)));
        }
        if let Some(x) = c.opt {
            parts.push_str(&format!(" (opt {})", v(x)));
        }
        if let Some(x) = c.max {
            parts.push_str(&format!(" (max {})", v(x)));
        }
        out.push_str(&format!("\t(constraint {}{parts})\n", c.kind.keyword()));
    }
    if let Some(s) = &r.severity {
        out.push_str(&format!("\t(severity {s})\n"));
    }
    out.push(')');
    out
}

/// `existing` with `set` rules put in place (same name) or added, and `remove` rules taken out;
/// every other byte kept. A missing file starts as `(version 1)`.
pub fn edit_dru(existing: Option<&str>, set: &[CustomRule], remove: &[String]) -> Result<String, String> {
    let mut text = existing.unwrap_or("(version 1)\n").to_owned();
    // Spans in the wrapped text are offset by the "(dru\n" prefix.
    const PREFIX: usize = "(dru\n".len();
    for name in remove {
        let root = parse(&format!("(dru\n{text}\n)")).map_err(|e| e.to_string())?;
        let span = root
            .children("rule")
            .find(|r| r.arg_text(0) == Some(name.as_str()))
            .map(|r| r.span.clone());
        if let Some(span) = span {
            let (mut a, mut b) = (span.start - PREFIX, span.end - PREFIX);
            while a > 0 && text[..a].ends_with([' ', '\t']) {
                a -= 1;
            }
            if text[b..].starts_with("\r\n") {
                b += 2;
            } else if text[b..].starts_with('\n') {
                b += 1;
            }
            text.replace_range(a..b, "");
        }
    }
    for rule in set {
        let root = parse(&format!("(dru\n{text}\n)")).map_err(|e| e.to_string())?;
        let new = rule_text(rule);
        let span = root
            .children("rule")
            .find(|r| r.arg_text(0) == Some(rule.name.as_str()))
            .map(|r| r.span.clone());
        match span {
            Some(span) => text.replace_range(span.start - PREFIX..span.end - PREFIX, &new),
            None => {
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push('\n');
                text.push_str(&new);
                text.push('\n');
            }
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRU: &str = "(version 1)\n\n# the user's own\n(rule \"keepout\"\n\t(condition \"A.Type == 'Via'\")\n\t(constraint disallow via))\n\n(rule \"thingsvu:length\"\n\t(condition \"A.NetClass == 'Default'\")\n\t(constraint length (max 50mm))\n)\n";

    fn width_rule() -> CustomRule {
        CustomRule {
            name: "thingsvu:power".into(),
            condition: "A.NetClass == 'Power'".into(),
            layer: Some("outer".into()),
            constraints: vec![
                RuleConstraint {
                    kind: ConstraintKind::TrackWidth,
                    min: Some(500_000),
                    opt: None,
                    max: None,
                },
                RuleConstraint {
                    kind: ConstraintKind::ViaCount,
                    min: Some(2),
                    opt: None,
                    max: None,
                },
            ],
            severity: Some("error".into()),
        }
    }

    #[test]
    fn rules_are_read_with_the_constraints_the_tools_know() {
        let rules = parse_dru(DRU).unwrap();
        assert_eq!(rules.len(), 2);
        assert!(rules[0].constraints.is_empty(), "disallow is not modelled");
        assert_eq!(rules[1].constraints[0].max, Some(50_000_000));
        assert_eq!(value("10mil", false), Some(254_000));
    }

    #[test]
    fn edits_keep_the_users_own_rules() {
        let added = edit_dru(Some(DRU), &[width_rule()], &[]).unwrap();
        assert!(added.contains("(constraint disallow via))"), "{added}");
        let back = parse_dru(&added).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[2], width_rule());
        let replaced = edit_dru(
            Some(&added),
            &[CustomRule {
                condition: "A.NetClass == 'Default'".into(),
                ..parse_dru(DRU).unwrap()[1].clone()
            }],
            &["thingsvu:power".into()],
        )
        .unwrap();
        let back = parse_dru(&replaced).unwrap();
        assert_eq!(
            back.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            ["keepout", "thingsvu:length"]
        );
        assert!(
            replaced.starts_with("(version 1)\n\n# the user's own\n(rule \"keepout\""),
            "{replaced}"
        );
        assert!(edit_dru(None, &[width_rule()], &[]).unwrap().starts_with("(version 1)"));
    }
}
