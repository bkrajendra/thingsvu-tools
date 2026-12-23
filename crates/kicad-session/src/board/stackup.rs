// SPDX-License-Identifier: GPL-3.0-or-later
//! Writing the board's stackup (Phase 19.2). `UpdateBoardStackup` is unhandled in the pinned
//! build (19.0), so the stackup goes into the board file: a live headless board changes its layer
//! count over the API (`SetBoardEnabledLayers`), is saved, has its file's stackup written, and is
//! reloaded; a file session's board file is written directly (its layer count cannot change). The
//! editor's board is not touched: the reload would drop the user's unsaved work.

use kicad_domain::impedance::Stackup;
use kicad_domain::stackup_edit::{verify_stackup, StackupTarget};
use kicad_domain::{ErrorCode, MutationState, ToolError};
use kicad_ipc::proto::kiapi::board::commands::{
    BoardEnabledLayersResponse, GetBoardEnabledLayers, SetBoardEnabledLayers,
};
use kicad_ipc::proto::kiapi::common::commands::{
    DocumentModifiedState, GetDocumentModifiedState, GetDocumentModifiedStateResponse,
};
use serde::Serialize;

use super::BoardSession;
use crate::errors::from_ipc_error;
use crate::session::Provider;

/// What applying a stackup did.
#[derive(Debug, Clone, Serialize)]
pub struct StackupReport {
    pub copper_layers_before: usize,
    pub copper_layers_after: usize,
    /// The stackup as KiCad (or the file) reads it afterwards.
    pub read_back: Stackup,
    pub problems: Vec<String>,
    pub saved: bool,
    pub backup_path: Option<String>,
}

fn kerr(m: impl Into<String>) -> ToolError {
    ToolError::new(ErrorCode::KicadError, m)
}

impl BoardSession {
    /// Refuses while the live board has unsaved changes; `what` says what goes through the file.
    pub(super) async fn refuse_unsaved(&self, what: &str) -> Result<(), ToolError> {
        let Some(ipc) = &self.ipc else { return Ok(()) };
        let mut ipc = ipc.lock().await;
        let document = ipc.document.clone();
        let state: GetDocumentModifiedStateResponse = ipc
            .client
            .call(&GetDocumentModifiedState {
                document: Some(document),
            })
            .await
            .map_err(|e| from_ipc_error(&e, false))?;
        if state.state != DocumentModifiedState::DmsUnmodified as i32 {
            return Err(ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "the board has unsaved changes; save it first (pcb_save): {what} written into the file and the board reloaded"
                ),
            ));
        }
        Ok(())
    }

    /// Changes the board file's text: a headless board is saved first and reloaded after; a file
    /// session keeps the earlier file, whose path is returned. Not for the editor's board, whose
    /// unsaved work the reload would drop.
    pub(super) async fn edit_file(
        &self,
        edit: impl FnOnce(&str) -> Result<String, String>,
    ) -> Result<Option<String>, ToolError> {
        let live = self.ipc.is_some();
        if live {
            self.save().await?;
        }
        let failed = |e: std::io::Error| kerr(e.to_string());
        let text = std::fs::read_to_string(&self.document_path).map_err(failed)?;
        let new = edit(&text).map_err(kerr)?;
        let backup = self.document_path.with_extension("kicad_pcb.thingsvu-bak");
        if !live {
            std::fs::write(&backup, &text).map_err(failed)?;
        }
        let tmp = self.document_path.with_extension("kicad_pcb.thingsvu-new");
        std::fs::write(&tmp, &new).map_err(failed)?;
        std::fs::rename(&tmp, &self.document_path).map_err(failed)?;
        if live {
            self.reload(true).await?;
            return Ok(None);
        }
        self.freshness.reset(&self.document_path);
        Ok(Some(backup.display().to_string()))
    }

    /// The copper finish the board names (`ENIG`, `HAL SnPb`, …), if any.
    pub async fn finish(&self) -> Result<Option<String>, ToolError> {
        use kicad_ipc::proto::kiapi::board::commands::{BoardStackupResponse, GetBoardStackup};
        match &self.ipc {
            None => {
                let text = std::fs::read_to_string(&self.document_path).map_err(|e| kerr(e.to_string()))?;
                Ok(kicad_sexpr::stackup::read_finish(&text))
            }
            Some(ipc) => {
                let mut ipc = ipc.lock().await;
                let document = ipc.document.clone();
                let r: BoardStackupResponse = ipc
                    .client
                    .call(&GetBoardStackup { board: Some(document) })
                    .await
                    .map_err(|e| from_ipc_error(&e, false))?;
                Ok(r.stackup
                    .and_then(|s| s.finish)
                    .map(|f| f.type_name)
                    .filter(|f| !f.is_empty() && f != "None"))
            }
        }
    }

    /// Applies `target`. A live board must have no unsaved changes (it is saved and reloaded);
    /// copper layers that go away must have nothing on them.
    pub async fn apply_stackup(&self, target: &StackupTarget) -> Result<StackupReport, ToolError> {
        if self.provider() == Provider::Gui {
            return Err(ToolError::new(
                ErrorCode::FeatureUnavailable,
                "the stackup is written into the board file and the board reloaded, which would drop the editor's unsaved work; \
                 set it in the editor (Board Setup > Physical Stackup), or close the editor and use a headless session",
            ));
        }
        let current = self.stackup().await?;
        let before = current.copper_layers().len();
        let after = target.stackup.copper_layers().len();
        // Layers that would go: refused while something is on them.
        if after < before {
            let data = self.read().await?;
            let gone: Vec<String> = current
                .copper_layers()
                .iter()
                .filter(|l| !target.stackup.copper_layers().contains(l))
                .map(|l| l.to_string())
                .collect();
            let used = data.tracks.iter().filter(|t| gone.contains(&t.layer)).count()
                + data
                    .zones
                    .iter()
                    .filter(|z| z.layers.iter().any(|l| gone.contains(l)))
                    .count();
            if used > 0 {
                return Err(ToolError::new(
                    ErrorCode::InvalidArgument,
                    format!(
                        "{} track(s) or zone(s) are on {}, which would be removed; move or delete them first",
                        used,
                        gone.join(", ")
                    ),
                ));
            }
        }
        match &self.ipc {
            None => {
                if after != before {
                    return Err(ToolError::new(
                        ErrorCode::FeatureUnavailable,
                        "changing the number of copper layers needs a live session (headless); a file session can change the stackup's values only",
                    ));
                }
                let backup = self
                    .edit_file(|text| {
                        kicad_sexpr::stackup::write_stackup(text, &target.stackup, target.finish.as_deref())
                    })
                    .await?;
                let read_back = self.stackup().await?;
                Ok(StackupReport {
                    copper_layers_before: before,
                    copper_layers_after: after,
                    problems: verify_stackup(&target.stackup, &read_back),
                    read_back,
                    saved: true,
                    backup_path: backup,
                })
            }
            Some(ipc) => {
                {
                    self.refuse_unsaved("the stackup is").await?;
                    let mut ipc = ipc.lock().await;
                    let document = ipc.document.clone();
                    if after != before {
                        let layers: BoardEnabledLayersResponse = ipc
                            .client
                            .call(&GetBoardEnabledLayers {
                                board: Some(document.clone()),
                            })
                            .await
                            .map_err(|e| from_ipc_error(&e, false))?;
                        let set: BoardEnabledLayersResponse = ipc
                            .client
                            .call(&SetBoardEnabledLayers {
                                board: Some(document.clone()),
                                copper_layer_count: after as u32,
                                layers: layers.layers,
                            })
                            .await
                            .map_err(|e| from_ipc_error(&e, true))?;
                        if set.copper_layer_count as usize != after {
                            return Err(kerr(format!(
                                "KiCad set {} copper layers instead of {after}",
                                set.copper_layer_count
                            ))
                            .with_mutation_state(MutationState::Unknown));
                        }
                    }
                }
                self.edit_file(|text| {
                    kicad_sexpr::stackup::write_stackup(text, &target.stackup, target.finish.as_deref())
                })
                .await
                .map_err(|e| e.with_mutation_state(MutationState::Applied))?;
                let read_back = self.stackup().await?;
                Ok(StackupReport {
                    copper_layers_before: before,
                    copper_layers_after: after,
                    problems: verify_stackup(&target.stackup, &read_back),
                    read_back,
                    saved: true,
                    backup_path: None,
                })
            }
        }
    }
}
