use std::sync::atomic::{AtomicU64, Ordering};

use rscreator_core::RenderPlan;
use serde::{Deserialize, Serialize};
use tokio::{sync::mpsc, task::JoinHandle};
use tokio_util::sync::CancellationToken;

use crate::EngineError;

static NEXT_JOB_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderJobId(String);

impl RenderJobId {
    pub(crate) fn next() -> Self {
        let id = NEXT_JOB_ID.fetch_add(1, Ordering::Relaxed);
        Self(format!("job-{id}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum RenderEvent {
    JobQueued { id: RenderJobId },
    ManifestLoaded { id: RenderJobId },
    PlanReady { id: RenderJobId, plan: RenderPlan },
    JobCompleted { id: RenderJobId },
    JobCancelled { id: RenderJobId },
    JobFailed { id: RenderJobId, error: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderResult {
    pub plan: RenderPlan,
}

pub struct RenderJob {
    id: RenderJobId,
    events: mpsc::UnboundedReceiver<RenderEvent>,
    task: JoinHandle<Result<RenderResult, EngineError>>,
    cancellation: CancellationToken,
}

impl RenderJob {
    pub(crate) fn new(
        id: RenderJobId,
        events: mpsc::UnboundedReceiver<RenderEvent>,
        task: JoinHandle<Result<RenderResult, EngineError>>,
        cancellation: CancellationToken,
    ) -> Self {
        Self {
            id,
            events,
            task,
            cancellation,
        }
    }

    pub fn id(&self) -> &RenderJobId {
        &self.id
    }

    pub async fn next_event(&mut self) -> Option<RenderEvent> {
        self.events.recv().await
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
    }

    pub async fn wait(self) -> Result<RenderResult, EngineError> {
        match self.task.await {
            Ok(result) => result,
            Err(error) => Err(EngineError::Join(error.to_string())),
        }
    }
}
