// SPDX-License-Identifier: GPL-3.0-or-later
//! The project journal (Phase 22.2, G2; Y2): `.thingsvu/journal.jsonl`, one JSON line per applied
//! plan (and per review, estimate, or verdict recorded on purpose), so the design's history and
//! its evidence outlive the conversation. Append-only; at 5 MB it moves to `journal.1.jsonl` and a
//! new file starts. Paths are relative to the project and an entry holds a summary and a hash of
//! the plan, not the plan itself. Meant to be committed with the project.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use kicad_domain::{ErrorCode, ToolError};
use serde::{Deserialize, Serialize};

/// The journal's file, in the project's `.thingsvu` folder.
pub const FILE: &str = "journal.jsonl";
/// Where a full journal goes.
pub const ROTATED: &str = "journal.1.jsonl";
/// The size at which the journal is rotated.
pub const ROTATE_BYTES: u64 = 5 * 1024 * 1024;
/// The longest line kept; a larger entry drops its `record` and says so.
pub const MAX_LINE: usize = 64 * 1024;

/// DRC or ERC counts at one moment.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub errors: u64,
    pub warnings: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unrouted: Option<u64>,
}

/// One check an apply ran, or could not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckEntry {
    pub name: String,
    /// `ran`, `passed`, `failed`, or `not_run`.
    pub state: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

/// One line of the journal.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// UTC, `2026-12-01T09:07:33Z`.
    pub at: String,
    /// `apply`, `review`, `accept`, or `repair`.
    pub kind: String,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    /// What the plan was (its kind), in a few words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub result_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drc_before: Option<Counts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drc_after: Option<Counts>,
    /// Defaults the server chose for the plan (a width from the net class, a heuristic).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assumed: Vec<String>,
    /// Checks that could not run, and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped: Vec<String>,
    /// Parts, nets, or other objects the entry is about.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
    /// Problems the apply reported.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
    /// KiCad version, provider, session.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provenance: BTreeMap<String, String>,
    /// The project's files on disk after the entry (name relative to the project, FNV-1a hash).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// A hash of the plan as shown to the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<String>,
    /// For a recorded review or verdict: its summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record: Option<serde_json::Value>,
}

fn kerr(path: &Path, e: std::io::Error) -> ToolError {
    ToolError::new(ErrorCode::KicadError, format!("cannot write {}: {e}", path.display()))
}

/// The journal's folder for a project.
pub fn dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".thingsvu")
}

/// The project's own files (`.kicad_pcb`, `.kicad_sch`, `.kicad_pro`, `.kicad_dru` at its root),
/// each with a hash of its bytes.
pub fn file_hashes(project_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(project_dir).into_iter().flatten().flatten() {
        let p = e.path();
        let ext = p.extension().and_then(|x| x.to_str()).unwrap_or_default();
        if crate::checkpoint::EXTENSIONS.contains(&ext) && p.is_file() {
            if let (Some(name), Ok(bytes)) = (p.file_name(), std::fs::read(&p)) {
                out.insert(
                    name.to_string_lossy().into_owned(),
                    kicad_domain::stamp::fnv64_bytes(&bytes),
                );
            }
        }
    }
    out
}

/// Held while the journal's files are used. Two calls that end together would otherwise both rotate
/// it, and the second drops the old file; and a reader could look between the two files.
static IN_USE: Mutex<()> = Mutex::new(());

fn alone() -> MutexGuard<'static, ()> {
    IN_USE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Appends `entry`, rotating the journal first when it has reached 5 MB. Returns the file.
pub fn append(project_dir: &Path, entry: &Entry) -> Result<PathBuf, ToolError> {
    let folder = dir(project_dir);
    std::fs::create_dir_all(&folder).map_err(|e| kerr(&folder, e))?;
    let path = folder.join(FILE);
    let _alone = alone();
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) >= ROTATE_BYTES {
        let old = folder.join(ROTATED);
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&path, &old).map_err(|e| kerr(&old, e))?;
    }
    let mut line = serde_json::to_string(entry).unwrap_or_default();
    if line.len() > MAX_LINE {
        let mut smaller = entry.clone();
        smaller.record = Some(serde_json::json!({ "dropped": "the record was too large for one journal line" }));
        smaller.checks.truncate(20);
        smaller.problems.truncate(20);
        smaller.objects.truncate(50);
        line = serde_json::to_string(&smaller).unwrap_or_default();
    }
    line.push('\n');
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| kerr(&path, e))?;
    f.write_all(line.as_bytes()).map_err(|e| kerr(&path, e))?;
    Ok(path)
}

/// What to read back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    pub tool: Option<String>,
    pub kind: Option<String>,
    /// Entries at or after this time (or date), as written.
    pub since: Option<String>,
    pub until: Option<String>,
    /// Entries about this object (a part, a net, a plan id).
    pub object: Option<String>,
    pub limit: usize,
}

/// The journal's entries, newest first, filtered; the second value counts lines that could not be
/// read.
pub fn read(project_dir: &Path, filter: &Filter) -> (Vec<Entry>, usize) {
    let folder = dir(project_dir);
    let mut all = Vec::new();
    let mut bad = 0usize;
    let texts = {
        let _alone = alone();
        [ROTATED, FILE].map(|name| std::fs::read_to_string(folder.join(name)))
    };
    for text in texts.into_iter().flatten() {
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<Entry>(line) {
                Ok(e) => all.push(e),
                Err(_) => bad += 1,
            }
        }
    }
    all.reverse();
    let keep = |e: &Entry| {
        filter.tool.as_ref().is_none_or(|t| &e.tool == t)
            && filter.kind.as_ref().is_none_or(|k| &e.kind == k)
            && filter.since.as_ref().is_none_or(|s| e.at.as_str() >= s.as_str())
            && filter
                .until
                .as_ref()
                .is_none_or(|u| e.at.as_str() <= u.as_str() || e.at.starts_with(u.as_str()))
            && filter
                .object
                .as_ref()
                .is_none_or(|o| e.objects.iter().any(|x| x == o) || e.plan_id.as_deref() == Some(o.as_str()))
    };
    let limit = if filter.limit == 0 { 50 } else { filter.limit };
    (all.into_iter().filter(keep).take(limit).collect(), bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_reads_filters_and_rotates() {
        let dir = std::env::temp_dir().join(format!("thingsvu-journal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.kicad_pcb"), "(kicad_pcb)").unwrap();
        let mut e = Entry {
            at: "2026-12-01T10:00:00Z".into(),
            kind: "apply".into(),
            tool: "pcb_apply_plan".into(),
            plan_id: Some("pcbplan-1".into()),
            ok: true,
            objects: vec!["+5V".into()],
            files: file_hashes(&dir),
            ..Default::default()
        };
        assert_eq!(e.files.len(), 1);
        append(&dir, &e).unwrap();
        e.at = "2026-12-02T10:00:00Z".into();
        e.tool = "sch_apply_plan".into();
        e.objects = vec!["R1".into()];
        append(&dir, &e).unwrap();
        let (all, bad) = read(&dir, &Filter::default());
        assert_eq!((all.len(), bad), (2, 0));
        assert_eq!(all[0].tool, "sch_apply_plan", "newest first");
        let f = Filter {
            object: Some("+5V".into()),
            ..Default::default()
        };
        assert_eq!(read(&dir, &f).0.len(), 1);
        let f = Filter {
            since: Some("2026-12-02".into()),
            ..Default::default()
        };
        assert_eq!(read(&dir, &f).0.len(), 1);
        // A full journal moves aside and both are read.
        let path = dir.join(".thingsvu").join(FILE);
        let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_len(ROTATE_BYTES).unwrap();
        append(&dir, &e).unwrap();
        assert!(dir.join(".thingsvu").join(ROTATED).is_file());
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entries_written_together_survive_a_rotation() {
        let dir = std::env::temp_dir().join(format!("thingsvu-journal-together-{}", std::process::id()));
        let folder = dir.join(".thingsvu");
        let full = "an old entry\n".repeat(ROTATE_BYTES as usize / 13 + 1);
        for _ in 0..50 {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(FILE), &full).unwrap();
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|s| {
                for _ in 0..8 {
                    s.spawn(|| {
                        start.wait();
                        append(&dir, &Entry::default()).unwrap();
                    });
                }
            });
            let now = std::fs::read_to_string(folder.join(FILE)).unwrap();
            assert_eq!(now.lines().count(), 8);
            let old = std::fs::read_to_string(folder.join(ROTATED)).unwrap();
            assert!(old == full, "the old journal changed");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
