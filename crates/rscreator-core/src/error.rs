use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid language tag `{0}`")]
    InvalidLanguageTag(String),
    #[error("invalid {kind} id `{value}`")]
    InvalidIdentifier { kind: &'static str, value: String },
    #[error("invalid manifest: {0}")]
    InvalidManifest(String),
}
