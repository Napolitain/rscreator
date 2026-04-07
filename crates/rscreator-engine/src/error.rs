use std::{io, path::PathBuf};

use rscreator_core::CoreError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("project manifest already exists at {0}")]
    ManifestAlreadyExists(PathBuf),
    #[error("project manifest not found at {0}")]
    ManifestNotFound(PathBuf),
    #[error("failed to create workspace directory {path}: {source}")]
    CreateDirectory { path: PathBuf, source: io::Error },
    #[error("failed to read manifest {path}: {source}")]
    ReadManifest { path: PathBuf, source: io::Error },
    #[error("failed to parse manifest {path}: {source}")]
    ParseManifest {
        path: PathBuf,
        source: serde_yaml::Error,
    },
    #[error("failed to serialize manifest {path}: {source}")]
    SerializeManifest {
        path: PathBuf,
        source: serde_yaml::Error,
    },
    #[error("failed to write manifest {path}: {source}")]
    WriteManifest { path: PathBuf, source: io::Error },
    #[error("failed to create sidecar directory {path}: {source}")]
    CreateSidecarDirectory { path: PathBuf, source: io::Error },
    #[error("failed to read sidecar directory {path}: {source}")]
    ReadSidecarDirectory { path: PathBuf, source: io::Error },
    #[error("failed to read sidecar text {path}: {source}")]
    ReadSidecarText { path: PathBuf, source: io::Error },
    #[error("invalid sidecar configuration: {0}")]
    InvalidSidecar(String),
    #[error("manifest references missing asset {0}")]
    MissingAsset(PathBuf),
    #[error("invalid narration configuration: {0}")]
    InvalidNarration(String),
    #[error("failed to create cache directory {path}: {source}")]
    CreateCacheDirectory { path: PathBuf, source: io::Error },
    #[error("failed to read cache file {path}: {source}")]
    ReadCacheFile { path: PathBuf, source: io::Error },
    #[error("failed to write cache file {path}: {source}")]
    WriteCacheFile { path: PathBuf, source: io::Error },
    #[error("{kind} provider failed: {message}")]
    Provider { kind: &'static str, message: String },
    #[error("unsupported render configuration: {0}")]
    UnsupportedRender(String),
    #[error("command `{program}` failed: {message}")]
    CommandFailed { program: String, message: String },
    #[error("background job failed: {0}")]
    Join(String),
    #[error("job cancelled")]
    Cancelled,
}
