use std::path::{Path, PathBuf};

use rscreator_core::RenderPlan;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    EngineError, ProjectRepository, ProjectStore,
    job::{RenderEvent, RenderJob, RenderJobId, RenderResult},
    narration::{
        NarrationRequest, NarrationResolution, SpeechSynthesizer, Translator,
        resolve_narration_with_store,
    },
    render::{CommandRunner, RenderRequest, RenderSummary, render_with_store},
    sidecar::{SidecarSyncRequest, SidecarSyncSummary, sync_sidecars_with_store},
};

#[derive(Debug, Clone)]
pub struct PlanRequest {
    project_root: PathBuf,
}

impl PlanRequest {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            project_root: root.as_ref().to_path_buf(),
        }
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }
}

#[derive(Debug, Clone)]
pub struct Engine<S = ProjectRepository> {
    store: S,
}

impl Engine<ProjectRepository> {
    pub fn new() -> Self {
        Self::with_store(ProjectRepository)
    }
}

impl<S> Default for Engine<S>
where
    S: ProjectStore + Default,
{
    fn default() -> Self {
        Self::with_store(S::default())
    }
}

impl<S> Engine<S>
where
    S: ProjectStore,
{
    pub fn with_store(store: S) -> Self {
        Self { store }
    }

    pub fn plan(&self, request: PlanRequest) -> Result<RenderPlan, EngineError> {
        let project = self.store.load(request.project_root())?;
        Ok(RenderPlan::build(&project.workspace, &project.manifest))
    }

    pub fn sync_sidecars(
        &self,
        request: SidecarSyncRequest,
    ) -> Result<SidecarSyncSummary, EngineError> {
        sync_sidecars_with_store(&self.store, &request)
    }

    pub fn resolve_narration<T, U>(
        &self,
        request: NarrationRequest,
        translator: &T,
        synthesizer: &U,
    ) -> Result<NarrationResolution, EngineError>
    where
        T: Translator,
        U: SpeechSynthesizer,
    {
        resolve_narration_with_store(&self.store, &request, translator, synthesizer)
    }

    pub fn render<T, U, C>(
        &self,
        request: RenderRequest,
        translator: &T,
        synthesizer: &U,
        command_runner: &C,
    ) -> Result<RenderSummary, EngineError>
    where
        T: Translator,
        U: SpeechSynthesizer,
        C: CommandRunner,
    {
        render_with_store(
            &self.store,
            &request,
            translator,
            synthesizer,
            command_runner,
        )
    }

    pub fn spawn_plan_job(&self, request: PlanRequest) -> RenderJob {
        let id = RenderJobId::next();
        let (event_sender, event_receiver) = mpsc::unbounded_channel();
        let cancellation = CancellationToken::new();
        let task_cancellation = cancellation.clone();
        let engine = self.clone();
        let job_id = id.clone();

        let task = tokio::spawn(async move {
            let _ = event_sender.send(RenderEvent::JobQueued { id: job_id.clone() });
            tokio::task::yield_now().await;

            if task_cancellation.is_cancelled() {
                let _ = event_sender.send(RenderEvent::JobCancelled { id: job_id.clone() });
                return Err(EngineError::Cancelled);
            }

            let plan_result = engine.plan(request);
            if task_cancellation.is_cancelled() {
                let _ = event_sender.send(RenderEvent::JobCancelled { id: job_id.clone() });
                return Err(EngineError::Cancelled);
            }

            match plan_result {
                Ok(plan) => {
                    let _ = event_sender.send(RenderEvent::ManifestLoaded { id: job_id.clone() });
                    let _ = event_sender.send(RenderEvent::PlanReady {
                        id: job_id.clone(),
                        plan: plan.clone(),
                    });
                    let _ = event_sender.send(RenderEvent::JobCompleted { id: job_id });
                    Ok(RenderResult { plan })
                }
                Err(error) => {
                    let _ = event_sender.send(RenderEvent::JobFailed {
                        id: job_id,
                        error: error.to_string(),
                    });
                    Err(error)
                }
            }
        });

        RenderJob::new(id, event_receiver, task, cancellation)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        fmt,
        path::{Path, PathBuf},
        sync::{Arc, Mutex, mpsc},
    };

    use rscreator_core::{ProjectManifest, WorkspacePaths};

    use crate::{EngineError, LoadedProject, RenderEvent};

    use super::{Engine, PlanRequest, ProjectStore};

    #[derive(Clone)]
    struct MockProjectStore {
        load_impl: Arc<dyn Fn(&Path) -> Result<LoadedProject, EngineError> + Send + Sync>,
        initialize_impl:
            Arc<dyn Fn(&Path, &str) -> Result<LoadedProject, EngineError> + Send + Sync>,
        save_impl:
            Arc<dyn Fn(&WorkspacePaths, &ProjectManifest) -> Result<(), EngineError> + Send + Sync>,
    }

    impl MockProjectStore {
        fn with_load(
            load_impl: impl Fn(&Path) -> Result<LoadedProject, EngineError> + Send + Sync + 'static,
        ) -> Self {
            Self {
                load_impl: Arc::new(load_impl),
                initialize_impl: Arc::new(|root, project_name| {
                    Ok(LoadedProject {
                        workspace: WorkspacePaths::new(root.to_path_buf()),
                        manifest: ProjectManifest::starter(project_name),
                    })
                }),
                save_impl: Arc::new(|_, _| Ok(())),
            }
        }
    }

    impl fmt::Debug for MockProjectStore {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("MockProjectStore").finish()
        }
    }

    impl ProjectStore for MockProjectStore {
        fn initialize(
            &self,
            root: &Path,
            project_name: &str,
        ) -> Result<LoadedProject, EngineError> {
            (self.initialize_impl)(root, project_name)
        }

        fn load(&self, root: &Path) -> Result<LoadedProject, EngineError> {
            (self.load_impl)(root)
        }

        fn save_manifest(
            &self,
            workspace: &WorkspacePaths,
            manifest: &ProjectManifest,
        ) -> Result<(), EngineError> {
            (self.save_impl)(workspace, manifest)
        }
    }

    fn loaded_project(root: &Path, project_name: &str) -> LoadedProject {
        LoadedProject {
            workspace: WorkspacePaths::new(root.to_path_buf()),
            manifest: ProjectManifest::starter(project_name),
        }
    }

    #[test]
    fn plan_uses_injected_store() {
        let load_calls = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
        let captured_calls = load_calls.clone();
        let store = MockProjectStore::with_load(move |root| {
            captured_calls
                .lock()
                .expect("lock calls")
                .push(root.to_path_buf());
            Ok(loaded_project(root, "Mocked"))
        });
        let engine = Engine::with_store(store);
        let project_root = PathBuf::from("/tmp/mock-project");

        let plan = engine
            .plan(PlanRequest::new(&project_root))
            .expect("plan should succeed");

        assert_eq!(plan.project_name, "Mocked");
        assert_eq!(
            load_calls.lock().expect("lock calls").as_slice(),
            &[project_root]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plan_job_emits_success_events() {
        let store = MockProjectStore::with_load(|root| Ok(loaded_project(root, "Mocked")));
        let engine = Engine::with_store(store);
        let mut job = engine.spawn_plan_job(PlanRequest::new("/tmp/mock-project"));
        let mut event_types = Vec::new();

        while let Some(event) = job.next_event().await {
            match &event {
                RenderEvent::JobQueued { .. } => event_types.push("queued"),
                RenderEvent::ManifestLoaded { .. } => event_types.push("loaded"),
                RenderEvent::PlanReady { plan, .. } => {
                    event_types.push("ready");
                    assert_eq!(plan.project_name, "Mocked");
                }
                RenderEvent::JobCompleted { .. } => {
                    event_types.push("completed");
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let result = job.wait().await.expect("job should succeed");

        assert_eq!(result.plan.project_name, "Mocked");
        assert_eq!(event_types, vec!["queued", "loaded", "ready", "completed"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plan_job_emits_failure_events() {
        let store = MockProjectStore::with_load(|_| Err(EngineError::Cancelled));
        let engine = Engine::with_store(store);
        let mut job = engine.spawn_plan_job(PlanRequest::new("/tmp/mock-project"));
        let mut saw_failure = false;

        while let Some(event) = job.next_event().await {
            match event {
                RenderEvent::JobQueued { .. } => {}
                RenderEvent::JobFailed { error, .. } => {
                    saw_failure = true;
                    assert_eq!(error, EngineError::Cancelled.to_string());
                    break;
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }

        let error = job.wait().await.expect_err("job should fail");

        assert!(saw_failure);
        assert!(matches!(error, EngineError::Cancelled));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plan_job_can_be_cancelled_during_load() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let captured_release_rx = release_rx.clone();
        let store = MockProjectStore::with_load(move |root| {
            started_tx.send(()).expect("signal start");
            captured_release_rx
                .lock()
                .expect("lock release receiver")
                .recv()
                .expect("wait for release");
            Ok(loaded_project(root, "Slow"))
        });
        let engine = Engine::with_store(store);
        let mut job = engine.spawn_plan_job(PlanRequest::new("/tmp/mock-project"));

        assert!(matches!(
            job.next_event().await,
            Some(RenderEvent::JobQueued { .. })
        ));

        started_rx.recv().expect("wait for load to start");
        job.cancel();
        release_tx.send(()).expect("release load");

        assert!(matches!(
            job.next_event().await,
            Some(RenderEvent::JobCancelled { .. })
        ));

        let error = job.wait().await.expect_err("job should be cancelled");
        assert!(matches!(error, EngineError::Cancelled));
    }
}
