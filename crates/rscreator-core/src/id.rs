use std::fmt;

use serde::{Deserialize, Serialize};

use crate::CoreError;

macro_rules! identifier_type {
    ($name:ident, $kind:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl AsRef<str>) -> Result<Self, CoreError> {
                Ok(Self(normalize_identifier($kind, value.as_ref())?))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl TryFrom<String> for $name {
            type Error = CoreError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

identifier_type!(AssetId, "asset");
identifier_type!(SegmentId, "segment");
identifier_type!(SlideId, "slide");

fn normalize_identifier(kind: &'static str, value: &str) -> Result<String, CoreError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(CoreError::InvalidIdentifier {
            kind,
            value: value.to_owned(),
        });
    }

    if !trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return Err(CoreError::InvalidIdentifier {
            kind,
            value: value.to_owned(),
        });
    }

    Ok(trimmed.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::{AssetId, SegmentId, SlideId};

    #[test]
    fn lowercases_identifiers() {
        let slide_id = SlideId::new("Intro_01").expect("valid slide id");
        let asset_id = AssetId::new("Cover-Image").expect("valid asset id");

        assert_eq!(slide_id.as_str(), "intro_01");
        assert_eq!(asset_id.as_str(), "cover-image");
        assert_eq!(
            SegmentId::new("Scene_01")
                .expect("valid segment id")
                .as_str(),
            "scene_01"
        );
    }

    #[test]
    fn rejects_invalid_characters() {
        assert!(SlideId::new("bad id").is_err());
        assert!(AssetId::new("../cover").is_err());
    }
}
