mod error;
mod job;
mod narration;
mod openai;
mod planner;
mod project;
mod render;
mod sidecar;

pub use error::EngineError;
pub use job::{RenderEvent, RenderJob, RenderJobId, RenderResult};
pub use narration::{
    LanguageNarration, NarrationRequest, NarrationResolution, ResolvedAudio,
    ResolvedSegmentNarration, ResolvedSegmentSource, ResolvedText, SpeechRequest,
    SpeechSynthesizer, TranslationRequest, Translator,
};
pub use openai::OpenAiProvider;
pub use planner::{Engine, PlanRequest};
pub use project::{LoadedProject, ProjectRepository, ProjectStore};
pub use render::{
    CommandOutput, CommandRunner, LanguageRenderOutput, RenderRequest, RenderSummary,
    SystemCommandRunner,
};
pub use sidecar::{SidecarSyncRequest, SidecarSyncSummary};
