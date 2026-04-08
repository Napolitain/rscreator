mod error;
mod id;
mod language;
mod manifest;
mod plan;
mod workspace;

pub use error::CoreError;
pub use id::{AssetId, SegmentId, SlideId};
pub use language::LanguageTag;
pub use manifest::{
    AssetKind, AssetRef, CacheMode, ClipTrim, ImportMode, InputConfig, MediaAlignment,
    MediaTimestamp, OpenAiConfig, OutputConfig, OutputFormat, ProjectManifest, ProjectMetadata,
    SegmentSpec, SidecarConfig, SlideNarration, SlideSpec, SourceClipSpec, SpeechSpeed, SyncMode,
    TimelineItem, TimingConfig, TtsLanguageConfig, WorkspaceConfig, WorkspaceOwnership,
};
pub use plan::{CacheLayout, PlanStage, PlannedSegment, PlannedSlide, RenderPlan};
pub use workspace::{PROJECT_MANIFEST_FILE, WorkspacePaths};
