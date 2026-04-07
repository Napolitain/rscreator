use std::fmt;

use serde::{Deserialize, Serialize};

use crate::CoreError;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct LanguageTag(String);

impl LanguageTag {
    pub fn new(value: impl AsRef<str>) -> Result<Self, CoreError> {
        let normalized = normalize_tag(value.as_ref())?;
        Ok(Self(normalized))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for LanguageTag {
    type Error = CoreError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<LanguageTag> for String {
    fn from(value: LanguageTag) -> Self {
        value.0
    }
}

impl fmt::Display for LanguageTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn normalize_tag(value: &str) -> Result<String, CoreError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 35 {
        return Err(CoreError::InvalidLanguageTag(value.to_owned()));
    }

    let parts: Vec<_> = trimmed.split('-').collect();
    if parts.is_empty() {
        return Err(CoreError::InvalidLanguageTag(value.to_owned()));
    }

    for part in &parts {
        if part.is_empty() || part.len() > 8 || !part.chars().all(|ch| ch.is_ascii_alphanumeric()) {
            return Err(CoreError::InvalidLanguageTag(value.to_owned()));
        }
    }

    Ok(trimmed.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::LanguageTag;

    #[test]
    fn rejects_invalid_tags() {
        assert!(LanguageTag::new("").is_err());
        assert!(LanguageTag::new("english!").is_err());
        assert!(LanguageTag::new("en-").is_err());
    }

    #[test]
    fn accepts_tags_at_total_length_limit() {
        let tag = "abcdefgh-ijklmnop-qrstuvwx-abcde-ab";
        assert_eq!(tag.len(), 35);
        assert!(LanguageTag::new(tag).is_ok());
    }

    #[test]
    fn rejects_tags_longer_than_total_length_limit() {
        let tag = "abcdefgh-ijklmnop-qrstuvwx-abcde-abc";
        assert_eq!(tag.len(), 36);
        assert!(LanguageTag::new(tag).is_err());
    }

    proptest! {
        #[test]
        fn normalizes_ascii_language_tags(parts in proptest::collection::vec("[A-Za-z0-9]{1,8}", 1..4)) {
            let raw = parts.join("-");
            let tag = LanguageTag::new(&raw).expect("generated tag should be valid");

            prop_assert_eq!(tag.as_str(), raw.to_ascii_lowercase());
        }
    }
}
