mod error;
mod id;
mod language;
mod manifest;
mod plan;
mod workspace;

pub use error::CoreError;
pub use id::{AssetId, SlideId};
pub use language::LanguageTag;
pub use manifest::{
    AssetKind, AssetRef, CacheMode, ImportMode, InputConfig, MediaAlignment, OpenAiConfig,
    OutputConfig, OutputFormat, ProjectManifest, ProjectMetadata, SidecarConfig, SlideNarration,
    SlideSpec, SpeechSpeed, SyncMode, TimingConfig, TtsLanguageConfig, WorkspaceConfig,
    WorkspaceOwnership,
};
pub use plan::{CacheLayout, PlanStage, PlannedSlide, RenderPlan};
pub use workspace::{PROJECT_MANIFEST_FILE, WorkspacePaths};
