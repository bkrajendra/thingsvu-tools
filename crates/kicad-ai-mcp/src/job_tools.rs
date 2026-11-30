// SPDX-License-Identifier: GPL-3.0-or-later
//! The job tools (Phase 19.7): `job_status`, `job_wait`, and `job_cancel`, for the long tools
//! started with `background: true` (pcb_autoroute_plan, pcb_run_drc, pcb_export,
//! pcb_fab_package, pcb_render).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use kicad_domain::{ErrorCode, ToolError};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use super::jobs::{Job, JobState};
use super::{envelope, KicadAiServer};

/// The work of a background job.
pub type JobWork = Pin<Box<dyn Future<Output = CallToolResult> + Send>>;

/// The longest one `job_wait` call blocks; a client's own request timeout is often 60 s.
const MOST_WAIT_S: u64 = 50;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobStatusArgs {
    /// One job. Omit to list every job of this server (running ones first).
    #[serde(default)]
    pub job_id: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobWaitArgs {
    pub job_id: String,
    /// Wait at most this many seconds (default 30, at most 50). A job still running then is
    /// reported with its progress; call again to keep waiting.
    #[serde(default)]
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobCancelArgs {
    pub job_id: String,
}

fn job_error(e: &ToolError) -> CallToolResult {
    envelope::error(&envelope::correlation_id(), e)
}

impl KicadAiServer {
    /// Starts `work` as a background job of the board session `session_id` and returns at once with
    /// the job. `cooperative`: the work ends itself when cancelled (it holds the job's control);
    /// otherwise a cancel aborts it.
    pub(crate) async fn start_job(
        &self,
        kind: &str,
        session_id: &str,
        cooperative: bool,
        work: impl FnOnce(KicadAiServer, Arc<Job>) -> JobWork,
    ) -> CallToolResult {
        let cid = envelope::correlation_id();
        if let Err(e) = self.board(session_id).await {
            return envelope::error(&cid, &e);
        }
        let server = self.clone();
        match self
            .state
            .jobs
            .start(kind, session_id, cooperative, |job| work(server, job))
        {
            Ok(job) => envelope::ok_with_state(
                &cid,
                kicad_domain::ResultState::Partial,
                json!({
                    "job": job.view(),
                    "note": "Started in the background. Follow it with job_wait (blocks up to 50 s per call) or job_status; \
                             stop it with job_cancel. job_wait returns the tool's own result when it is done.",
                }),
                vec![],
                vec![],
            ),
            Err(e) => envelope::error(&cid, &e),
        }
    }

    fn job_finished_result(job: &Job) -> CallToolResult {
        let cid = envelope::correlation_id();
        let outcome = job.result();
        let envelope_of = outcome
            .as_ref()
            .and_then(|r| r.structured_content.clone())
            .unwrap_or(Value::Null);
        let state = job.state();
        let mut result = match state {
            JobState::Cancelled => envelope::ok(
                &cid,
                json!({ "job": job.view(), "outcome": envelope_of,
                        "note": "Cancelled: the work was stopped and nothing was changed on the board." }),
                vec![],
                vec![],
            ),
            _ => envelope::ok(
                &cid,
                json!({ "job": job.view(), "outcome": envelope_of }),
                vec![],
                vec![],
            ),
        };
        // An image the tool returned (pcb_render) comes along.
        if let Some(r) = outcome {
            result
                .content
                .extend(r.content.into_iter().filter(|c| c.as_text().is_none()));
        }
        result
    }
}

#[tool_router(router = job_router, vis = "pub(super)")]
impl KicadAiServer {
    #[tool(
        name = "job_status",
        description = "Report background jobs (started by a long tool called with background: true: \\npcb_autoroute_plan, pcb_run_drc, pcb_export, pcb_fab_package, pcb_render): kind, board session, state \\n(running, done, failed, cancelled), progress text and fraction when known, and elapsed time. \\nGive job_id for one, or nothing for all. Read-only; returns at once. Jobs end with the server."
    )]
    pub async fn job_status(&self, Parameters(args): Parameters<JobStatusArgs>) -> CallToolResult {
        let cid = envelope::correlation_id();
        match args.job_id {
            Some(id) => match self.state.jobs.get(&id) {
                Ok(job) => envelope::ok(&cid, json!({ "job": job.view() }), vec![], vec![]),
                Err(e) => job_error(&e),
            },
            None => {
                let mut jobs = self.state.jobs.all();
                jobs.sort_by_key(|j| (j.state() != JobState::Running, std::cmp::Reverse(j.id.clone())));
                let views: Vec<Value> = jobs.iter().map(|j| j.view()).collect();
                envelope::ok(&cid, json!({ "jobs": views }), vec![], vec![])
            }
        }
    }

    #[tool(
        name = "job_wait",
        description = "Wait for a background job, up to wait_s seconds (default 30, at most 50). When it is \\nfinished, returns its state and the tool's own result under outcome (for pcb_autoroute_plan, the plan to \\nshow the user and apply with pcb_apply_plan). When it is still running, returns its progress (result_state \\npartial): call again to keep waiting, or job_cancel to stop it."
    )]
    pub async fn job_wait(&self, Parameters(args): Parameters<JobWaitArgs>) -> CallToolResult {
        let job = match self.state.jobs.get(&args.job_id) {
            Ok(j) => j,
            Err(e) => return job_error(&e),
        };
        let wait = args.wait_s.unwrap_or(30).min(MOST_WAIT_S);
        if job.wait(Duration::from_secs(wait)).await {
            Self::job_finished_result(&job)
        } else {
            envelope::ok_with_state(
                &envelope::correlation_id(),
                kicad_domain::ResultState::Partial,
                json!({ "job": job.view(), "note": "Still running; call job_wait again, or job_cancel." }),
                vec![],
                vec![],
            )
        }
    }

    #[tool(
        name = "job_cancel",
        description = "Cancel a background job. An autoroute ends Freerouting and every process it started, and no \\nplan is made; DRC and exports end their kicad-cli run (files half written are left in the output folder \\nand say nothing about the board). The board itself is never changed by a job. Returns the job once it \\nhas stopped (a few seconds at most)."
    )]
    pub async fn job_cancel(&self, Parameters(args): Parameters<JobCancelArgs>) -> CallToolResult {
        let job = match self.state.jobs.get(&args.job_id) {
            Ok(j) => j,
            Err(e) => return job_error(&e),
        };
        if !job.cancel() {
            return job_error(&ToolError::new(
                ErrorCode::InvalidArgument,
                format!(
                    "job {} has already finished ({:?}); job_wait returns its result",
                    job.id,
                    job.state()
                ),
            ));
        }
        if !job.wait(Duration::from_secs(15)).await {
            return job_error(&ToolError::new(
                ErrorCode::KicadError,
                format!(
                    "job {} was asked to stop but has not yet; job_status shows when it does",
                    job.id
                ),
            ));
        }
        Self::job_finished_result(&job)
    }
}
