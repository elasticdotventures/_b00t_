//! `HiveExecutor` — the agent logic behind the standard A2A server, with the
//! salvaged claim/dedup gate wired in.
//!
//! Standard behaviour: every incoming message runs through the A2A task
//! lifecycle (`Working` → artifact → `Completed`). The b00t extension: if a
//! [`ClaimGate`] is attached, the task is fingerprinted and atomically
//! claimed *before* the work runs — a duplicate task ends the task
//! `Failed` with the dedup reason instead of doing the work twice. The
//! outcome travels on the standard wire (task status + message), no custom
//! frames.
//!
//! Claim lifecycle: the winner *releases* the claim (`finish(true)`) when the
//! work events have all been emitted — completed work is then visible to
//! other claimants as [`ClaimResult::AlreadyCompleted`], never left
//! in-flight. A loser never touches the winner's lease.

use std::sync::Arc;

use a2a::{
    A2AError, Artifact, Message, Part, Role, StreamResponse, TaskArtifactUpdateEvent, TaskState,
    TaskStatus, TaskStatusUpdateEvent,
};
use a2a_server::{AgentExecutor, ExecutorContext};
use futures::stream::{self, BoxStream, StreamExt};

use crate::dedup::{task_fingerprint, ClaimGate};

/// Claim lease TTL for in-flight work (seconds). After this, an abandoned
/// claim can be re-taken by another node.
const CLAIM_TTL_SECONDS: i64 = 300;

/// The node's A2A executor.
pub struct HiveExecutor {
    node: String,
    gate: Option<Arc<ClaimGate>>,
}

impl HiveExecutor {
    pub fn new(node: impl Into<String>) -> Self {
        Self {
            node: node.into(),
            gate: None,
        }
    }

    /// Attach the dedup gate (b00t extension). Without it the executor runs
    /// every task — still standard-compliant, just without cross-agent dedup.
    pub fn with_gate(mut self, gate: Arc<ClaimGate>) -> Self {
        self.gate = Some(gate);
        self
    }

    pub fn node(&self) -> &str {
        &self.node
    }
}

impl AgentExecutor for HiveExecutor {
    fn execute(
        &self,
        ctx: ExecutorContext,
    ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
        let (task_id, context_id) = ctx.task_info();
        let text = ctx
            .message
            .as_ref()
            .and_then(Message::text)
            .unwrap_or_default()
            .trim()
            .to_string();

        match &self.gate {
            None => Box::pin(stream::iter(vec![
                Ok(status(&task_id, &context_id, TaskState::Working, None)),
                Ok(artifact(&task_id, &context_id, &text)),
                Ok(status(&task_id, &context_id, TaskState::Completed, None)),
            ])),
            Some(gate) => {
                // Dedup extension: fingerprint the task, claim atomically.
                let fp = task_fingerprint("task", &[], &text);
                match gate.try_claim(&fp, CLAIM_TTL_SECONDS) {
                    Ok(b00t_workboard::ClaimResult::Winner) => {
                        // Release the claim when the last work event is
                        // produced: completed work must read as
                        // AlreadyCompleted to other claimants, never left
                        // in-flight. (This futures version has no
                        // `inspect_last`; enumerate + then fires the release
                        // exactly when the final event is produced.)
                        // Owned clone: the stream must outlive `&self`.
                        let gate = Arc::clone(gate);
                        let events = vec![
                            Ok(status(&task_id, &context_id, TaskState::Working, None)),
                            Ok(artifact(&task_id, &context_id, &text)),
                            Ok(status(&task_id, &context_id, TaskState::Completed, None)),
                        ];
                        let last = events.len() - 1;
                        Box::pin(
                            stream::iter(events)
                                .enumerate()
                                .then(move |(idx, item)| {
                                    let gate = Arc::clone(&gate);
                                    let fp = fp.clone();
                                    async move {
                                        if idx == last {
                                            let _ = gate.finish(&fp, true);
                                        }
                                        item
                                    }
                                }),
                        )
                    }
                    Ok(other) => {
                        // Duplicate: standard Failed status carries the
                        // reason. The loser never touches the holder's lease.
                        let reason =
                            format!("dedup: task already held or done ({other:?}) in the hive");
                        Box::pin(stream::iter(vec![Ok(status(
                            &task_id,
                            &context_id,
                            TaskState::Failed,
                            Some(&reason),
                        ))]))
                    }
                    Err(e) => Box::pin(stream::iter(vec![Err(A2AError::internal(format!(
                        "dedup gate unavailable: {e}"
                    )))])),
                }
            }
        }
    }

    fn cancel(
        &self,
        ctx: ExecutorContext,
    ) -> BoxStream<'static, Result<StreamResponse, A2AError>> {
        let (task_id, context_id) = ctx.task_info();
        let canceled = status(&task_id, &context_id, TaskState::Canceled, None);
        Box::pin(stream::once(async move { Ok(canceled) }))
    }
}

/// A status update for the task, with an optional message from the agent.
fn status(
    task_id: &str,
    context_id: &str,
    state: TaskState,
    message: Option<&str>,
) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent {
        task_id: task_id.to_string(),
        context_id: context_id.to_string(),
        status: TaskStatus {
            state,
            message: message.map(|text| Message::new(Role::Agent, vec![Part::text(text)])),
            timestamp: None,
        },
        metadata: None,
    })
}

/// The task's result artifact: the echo of the work done.
fn artifact(task_id: &str, context_id: &str, text: &str) -> StreamResponse {
    StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent {
        task_id: task_id.to_string(),
        context_id: context_id.to_string(),
        artifact: Artifact {
            artifact_id: "result".to_string(),
            name: Some("hive-result".to_string()),
            description: Some("Result of the hive task".to_string()),
            parts: vec![Part::text(text)],
            metadata: None,
            extensions: None,
        },
        append: Some(false),
        last_chunk: Some(true),
        metadata: None,
    })
}