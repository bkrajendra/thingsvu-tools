// SPDX-License-Identifier: GPL-3.0-or-later
//! `--tools`: serve only some of the tools. A tool outside the chosen groups is neither listed nor
//! run, so a client can be given a set that suits its work, and a reviewer one that cannot change
//! anything.

use std::collections::BTreeSet;

/// The tools that only read a design. Nothing that ends in `_plan` is here: a plan changes nothing,
/// but a reviewer has no use for one. Nor are the reloads, which can drop unsaved changes.
const REVIEW: [&str; 45] = [
    "bom_get",
    "bom_review",
    "checkpoint_diff",
    "checkpoint_list",
    "design_readiness",
    "fp_get",
    "fp_search",
    "job_cancel",
    "job_status",
    "job_wait",
    "journal_list",
    "lib_check",
    "parts_lookup",
    "pcb_close",
    "pcb_connectivity",
    "pcb_diff_pairs",
    "pcb_estimate",
    "pcb_get_footprint",
    "pcb_impedance",
    "pcb_info",
    "pcb_intent",
    "pcb_list_drawings",
    "pcb_list_footprints",
    "pcb_list_nets",
    "pcb_list_tracks",
    "pcb_mechanical_info",
    "pcb_open",
    "pcb_render",
    "pcb_review",
    "pcb_rules",
    "pcb_run_drc",
    "sch_describe_layout",
    "sch_get_netlist",
    "sch_get_symbol_pins",
    "sch_hierarchy",
    "sch_list_symbols",
    "sch_render",
    "sch_review",
    "sch_run_erc",
    "session_close",
    "session_list_documents",
    "session_open",
    "session_status",
    "sym_get",
    "sym_search",
];

/// Served with every group but `review`: the sessions, the project's record, and long work.
const COMMON: [&str; 5] = ["session_", "checkpoint_", "job_", "journal_", "design_"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ToolGroup {
    /// Schematics, their parts and BOM.
    Schematic,
    /// Boards, from the outline to the manufacturing files.
    Board,
    /// Symbols and footprints, and bringing new ones into the project.
    Library,
    /// Only what reads.
    Review,
}

impl ToolGroup {
    pub const ALL: [(&'static str, ToolGroup); 4] = [
        ("schematic", ToolGroup::Schematic),
        ("board", ToolGroup::Board),
        ("library", ToolGroup::Library),
        ("review", ToolGroup::Review),
    ];

    fn has(self, tool: &str) -> bool {
        let starts = |prefixes: &[&str]| prefixes.iter().any(|p| tool.starts_with(p));
        let own: &[&str] = match self {
            ToolGroup::Schematic => &["sch_", "sym_", "fp_", "bom_", "parts_", "readiness_"],
            ToolGroup::Board => &["pcb_", "fp_", "readiness_"],
            ToolGroup::Library => &["lib_", "sym_", "fp_", "parts_"],
            ToolGroup::Review => return REVIEW.contains(&tool),
        };
        starts(own) || starts(&COMMON)
    }
}

/// The groups named in `--tools`, separated by commas.
pub fn parse(names: &str) -> Result<BTreeSet<ToolGroup>, String> {
    let known = || ToolGroup::ALL.map(|(n, _)| n).join(", ");
    let groups = names
        .split(',')
        .map(|name| {
            let group = ToolGroup::ALL.iter().find(|(n, _)| *n == name.trim());
            group.map(|(_, g)| *g).ok_or_else(|| {
                format!(
                    "--tools: there is no group '{}'; the groups are {}",
                    name.trim(),
                    known()
                )
            })
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if groups.contains(&ToolGroup::Review) && groups.len() > 1 {
        return Err("--tools: review only reads, so it goes with no other group".into());
    }
    Ok(groups)
}

/// Whether a server with these groups serves `tool`; without groups it serves them all.
pub fn serves(groups: &BTreeSet<ToolGroup>, tool: &str) -> bool {
    groups.is_empty() || groups.iter().any(|g| g.has(tool))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_are_read_and_wrong_ones_refused() {
        let two = parse("schematic, board").unwrap();
        assert!(serves(&two, "sch_apply_plan") && serves(&two, "pcb_save") && !serves(&two, "lib_apply_plan"));
        assert!(serves(&BTreeSet::new(), "lib_apply_plan"));
        assert!(parse("boards")
            .unwrap_err()
            .contains("schematic, board, library, review"));
        assert!(parse("").is_err());
        assert!(parse("review,board").is_err());
    }
}
