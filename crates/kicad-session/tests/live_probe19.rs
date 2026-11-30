// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 19.0 probe: writing a board's rules and stackup over the API on the pinned build:
//! custom rules (valid and invalid), severities and predefined sizes, the copper layer count,
//! and `UpdateBoardStackup`; then what the saved files hold. Skipped unless `KICAD_LIVE=1`.

use std::fmt::Debug;
use std::path::PathBuf;

use kicad_ipc::proto::kiapi::board::commands::{
    BoardDesignRulesResponse, BoardEnabledLayersResponse, BoardStackupResponse, CustomRulesResponse,
    GetBoardDesignRules, GetBoardEnabledLayers, GetBoardStackup, GetCustomDesignRules, SetBoardDesignRules,
    SetBoardEnabledLayers, SetCustomDesignRules, UpdateBoardStackup,
};
use kicad_ipc::proto::kiapi::board::{
    custom_rule_constraint, CustomRule, CustomRuleConstraint, CustomRuleConstraintType, CustomRuleLayerMode,
    DrcErrorType, DrcSeveritySetting, PresetTrackWidth,
};
use kicad_ipc::proto::kiapi::common::types::{Distance, MinOptMax, RuleSeverity};
use kicad_session::{BoardSession, SessionConfig};

fn show<T: Debug, E: Debug>(name: &str, r: &Result<T, E>) {
    let text = match r {
        Ok(v) => format!("OK {v:?}"),
        Err(e) => format!("ERR {e:?}"),
    };
    println!("PROBE19 {name} {}", text.chars().take(900).collect::<String>());
}

fn rule(name: &str, condition: &str, t: CustomRuleConstraintType, max_mm: f64, outer: bool) -> CustomRule {
    CustomRule {
        name: name.into(),
        condition: condition.into(),
        constraints: vec![CustomRuleConstraint {
            r#type: t as i32,
            value: Some(custom_rule_constraint::Value::Numeric(MinOptMax {
                min: None,
                opt: None,
                max: Some((max_mm * 1e6) as i32),
            })),
            ..Default::default()
        }],
        layer_condition: outer.then_some(kicad_ipc::proto::kiapi::board::custom_rule::LayerCondition::LayerMode(
            CustomRuleLayerMode::CrlmOuter as i32,
        )),
        ..Default::default()
    }
}

#[tokio::test]
async fn writing_rules_layers_and_stackup() {
    if std::env::var("KICAD_LIVE").as_deref() != Ok("1") {
        eprintln!("skipped: set KICAD_LIVE=1");
        return;
    }
    let installs = kicad_cli_runner::discover(&[]).await;
    let dir = std::env::temp_dir().join(format!("thingsvu-probe19-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/v11/regulator-board");
    for f in ["regulator.kicad_pcb", "regulator.kicad_sch"] {
        std::fs::copy(root.join(f), dir.join(f)).unwrap();
    }
    let pcb = dir.join("regulator.kicad_pcb");
    let board = BoardSession::open_headless(&SessionConfig::default(), &installs, &pcb)
        .await
        .unwrap();
    let doc = board.document_specifier().await.unwrap();

    // Custom rules: two valid ones, then one KiCad cannot parse.
    let good = vec![
        rule(
            "thingsvu:length",
            "A.NetClass == 'Default'",
            CustomRuleConstraintType::CrctLength,
            50.0,
            false,
        ),
        rule(
            "thingsvu:width_outer",
            "A.NetName == '/VIN'",
            CustomRuleConstraintType::CrctTrackWidth,
            2.0,
            true,
        ),
    ];
    let r: Result<CustomRulesResponse, _> = board
        .raw_call(&SetCustomDesignRules {
            board: Some(doc.clone()),
            rules: good.clone(),
        })
        .await;
    show("SetCustomDesignRules(good)", &r);
    let r: Result<CustomRulesResponse, _> = board
        .raw_call(&GetCustomDesignRules {
            board: Some(doc.clone()),
        })
        .await;
    show("GetCustomDesignRules", &r);
    let mut bad = good.clone();
    bad.push(rule(
        "thingsvu:bad",
        "A.NetClas == ",
        CustomRuleConstraintType::CrctLength,
        10.0,
        false,
    ));
    let r: Result<CustomRulesResponse, _> = board
        .raw_call(&SetCustomDesignRules {
            board: Some(doc.clone()),
            rules: bad,
        })
        .await;
    show("SetCustomDesignRules(bad condition)", &r);
    let r: Result<CustomRulesResponse, _> = board
        .raw_call(&GetCustomDesignRules {
            board: Some(doc.clone()),
        })
        .await;
    show("GetCustomDesignRules(after bad)", &r);
    let _: Result<CustomRulesResponse, _> = board
        .raw_call(&SetCustomDesignRules {
            board: Some(doc.clone()),
            rules: good,
        })
        .await;

    // Severities and predefined sizes.
    let r: Result<BoardDesignRulesResponse, _> = board
        .raw_call(&GetBoardDesignRules {
            board: Some(doc.clone()),
        })
        .await;
    if let Ok(resp) = &r {
        let rules = resp.rules.clone().unwrap_or_default();
        println!(
            "PROBE19 rules before: {} severities, {} exclusions, sizes {:?}",
            rules.severities.len(),
            rules.exclusions.len(),
            rules
                .predefined_sizes
                .as_ref()
                .map(|p| (p.tracks.len(), p.vias.len(), p.diff_pairs.len()))
        );
        let mut rules = rules;
        rules.severities.push(DrcSeveritySetting {
            rule_type: DrcErrorType::DrcetSilkEdgeClearance as i32,
            severity: RuleSeverity::RsIgnore as i32,
        });
        let sizes = rules.predefined_sizes.get_or_insert_with(Default::default);
        sizes.tracks.push(PresetTrackWidth {
            width: Some(Distance { value_nm: 800_000 }),
        });
        let set: Result<BoardDesignRulesResponse, _> = board
            .raw_call(&SetBoardDesignRules {
                board: Some(doc.clone()),
                rules: Some(rules),
            })
            .await;
        show("SetBoardDesignRules(severity, size)", &set.as_ref().map(|_| "ok"));
        let after: Result<BoardDesignRulesResponse, _> = board
            .raw_call(&GetBoardDesignRules {
                board: Some(doc.clone()),
            })
            .await;
        if let Ok(a) = after {
            let r = a.rules.unwrap_or_default();
            println!(
                "PROBE19 rules after: severities {:?}; track sizes {:?}",
                r.severities
                    .iter()
                    .filter(|s| s.severity == RuleSeverity::RsIgnore as i32)
                    .collect::<Vec<_>>(),
                r.predefined_sizes
                    .map(|p| p.tracks.iter().map(|t| t.width.map(|w| w.value_nm)).collect::<Vec<_>>())
            );
        }
    } else {
        show("GetBoardDesignRules", &r);
    }

    // Layers: two copper layers to four.
    let r: Result<BoardEnabledLayersResponse, _> = board
        .raw_call(&GetBoardEnabledLayers {
            board: Some(doc.clone()),
        })
        .await;
    show(
        "GetBoardEnabledLayers",
        &r.as_ref().map(|l| (l.copper_layer_count, l.layers.len())),
    );
    if let Ok(l) = r {
        let set: Result<BoardEnabledLayersResponse, _> = board
            .raw_call(&SetBoardEnabledLayers {
                board: Some(doc.clone()),
                copper_layer_count: 4,
                layers: l.layers.clone(),
            })
            .await;
        show(
            "SetBoardEnabledLayers(4)",
            &set.as_ref().map(|l| (l.copper_layer_count, l.layers.len())),
        );
    }
    let r: Result<BoardStackupResponse, _> = board
        .raw_call(&GetBoardStackup {
            board: Some(doc.clone()),
        })
        .await;
    if let Ok(s) = &r {
        let layers = s.stackup.as_ref().map(|s| s.layers.clone()).unwrap_or_default();
        println!(
            "PROBE19 stackup after 4 layers: {:?}",
            layers
                .iter()
                .map(|l| format!(
                    "{}:{}:{}",
                    l.r#type,
                    l.user_name,
                    l.thickness.map(|t| t.value_nm).unwrap_or(0)
                ))
                .collect::<Vec<_>>()
        );
        // UpdateBoardStackup with one dielectric thicker.
        let mut stackup = s.stackup.clone().unwrap_or_default();
        if let Some(d) = stackup.layers.iter_mut().find(|l| l.r#type == 2) {
            d.thickness = Some(Distance { value_nm: 300_000 });
        }
        let up: Result<BoardStackupResponse, _> = board
            .raw_call(&UpdateBoardStackup {
                board: Some(doc.clone()),
                stackup: Some(stackup),
            })
            .await;
        show("UpdateBoardStackup", &up.as_ref().map(|_| "ok"));
    } else {
        show("GetBoardStackup", &r);
    }
    let saved = board.save().await;
    println!("PROBE19 save {:?}", saved.map(|_| ()));
    let text = std::fs::read_to_string(&pcb).unwrap_or_default();
    println!(
        "PROBE19 file: In1.Cu {} In2.Cu {} stackup {} ",
        text.contains("\"In1.Cu\""),
        text.contains("\"In2.Cu\""),
        text.contains("(stackup")
    );
    let dru = dir.join("regulator.kicad_dru");
    println!(
        "PROBE19 .kicad_dru exists {}: {}",
        dru.exists(),
        std::fs::read_to_string(&dru).unwrap_or_default().replace('\n', " ")
    );
    let pro = std::fs::read_to_string(dir.join("regulator.kicad_pro")).unwrap_or_default();
    println!(
        "PROBE19 .kicad_pro: silk_edge_clearance ignore {}, 0.8 track {}",
        pro.contains("\"silk_edge_clearance\": \"ignore\""),
        pro.contains("0.8")
    );

    // The stackup written into the saved file, then the board reloaded.
    let stackup = "(stackup
\t\t\t(layer \"F.SilkS\" (type \"Top Silk Screen\"))
\t\t\t(layer \"F.Paste\" (type \"Top Solder Paste\"))
\t\t\t(layer \"F.Mask\" (type \"Top Solder Mask\") (thickness 0.01))
\t\t\t(layer \"F.Cu\" (type \"copper\") (thickness 0.035))
\t\t\t(layer \"dielectric 1\" (type \"prepreg\") (thickness 0.2104) (material \"7628\") (epsilon_r 4.4) (loss_tangent 0.02))
\t\t\t(layer \"In1.Cu\" (type \"copper\") (thickness 0.0152))
\t\t\t(layer \"dielectric 2\" (type \"core\") (thickness 1.065) (material \"FR4\") (epsilon_r 4.6) (loss_tangent 0.02))
\t\t\t(layer \"In2.Cu\" (type \"copper\") (thickness 0.0152))
\t\t\t(layer \"dielectric 3\" (type \"prepreg\") (thickness 0.2104) (material \"7628\") (epsilon_r 4.4) (loss_tangent 0.02))
\t\t\t(layer \"B.Cu\" (type \"copper\") (thickness 0.035))
\t\t\t(layer \"B.Mask\" (type \"Bottom Solder Mask\") (thickness 0.01))
\t\t\t(layer \"B.Paste\" (type \"Bottom Solder Paste\"))
\t\t\t(layer \"B.SilkS\" (type \"Bottom Silk Screen\"))
\t\t\t(copper_finish \"ENIG\")
\t\t\t(dielectric_constraints no)
\t\t)
\t\t";
    let at = text.find("(setup").map(|i| i + "(setup".len()).unwrap();
    let after_ws = text[at..].find('(').map(|k| at + k).unwrap();
    let mut edited = text.clone();
    edited.insert_str(after_ws, stackup);
    std::fs::write(&pcb, &edited).unwrap();
    let r = board.reload(true).await;
    println!("PROBE19 reload after the file edit: {:?}", r.map(|r| r.reloaded));
    let r: Result<BoardStackupResponse, _> = board
        .raw_call(&GetBoardStackup {
            board: Some(doc.clone()),
        })
        .await;
    if let Ok(s) = &r {
        let layers = s.stackup.as_ref().map(|s| s.layers.clone()).unwrap_or_default();
        println!(
            "PROBE19 stackup read back: {:?} finish {:?}",
            layers
                .iter()
                .filter(|l| l.r#type == 1 || l.r#type == 2)
                .map(|l| format!(
                    "{}:{}:{}:{:?}",
                    l.r#type,
                    l.user_name,
                    l.thickness.map(|t| t.value_nm).unwrap_or(0),
                    match &l.details {
                        Some(kicad_ipc::proto::kiapi::board::board_stackup_layer::Details::Dielectric(d)) => d
                            .layer
                            .iter()
                            .map(|x| (x.epsilon_r, x.material_name.clone()))
                            .collect::<Vec<_>>(),
                        _ => vec![],
                    }
                ))
                .collect::<Vec<_>>(),
            s.stackup.as_ref().and_then(|s| s.finish.clone())
        );
    } else {
        show("GetBoardStackup after reload", &r);
    }
    let _ = board.save().await;
    let again = std::fs::read_to_string(&pcb).unwrap_or_default();
    println!(
        "PROBE19 saved again: stackup kept {} 0.2104 kept {} ENIG {}",
        again.contains("(stackup"),
        again.contains("0.2104"),
        again.contains("ENIG")
    );
}
