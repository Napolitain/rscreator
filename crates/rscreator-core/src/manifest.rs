use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    path::{Component, Path},
};

use serde::{Deserialize, Serialize};

use crate::{AssetId, CoreError, LanguageTag, SegmentId, SlideId};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectManifest {
    pub project: ProjectMetadata,
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    #[serde(default)]
    pub sidecars: SidecarConfig,
    pub input: InputConfig,
    #[serde(default)]
    pub output: OutputConfig,
    #[serde(default)]
    pub timing: TimingConfig,
    #[serde(default)]
    pub openai: OpenAiConfig,
    #[serde(default)]
    pub slides: Vec<SlideSpec>,
    #[serde(default)]
    pub timeline: Vec<TimelineItem>,
}

impl ProjectManifest {
    pub fn starter(name: impl Into<String>) -> Self {
        let input_language = LanguageTag::new("en").expect("default language must be valid");

        Self {
            project: ProjectMetadata {
                name: name.into(),
                manifest_version: 1,
            },
            workspace: WorkspaceConfig::default(),
            sidecars: SidecarConfig::default(),
            input: InputConfig {
                language: input_language.clone(),
            },
            output: OutputConfig {
                languages: vec![input_language],
                ..OutputConfig::default()
            },
            timing: TimingConfig::default(),
            openai: OpenAiConfig::default(),
            slides: Vec::new(),
            timeline: Vec::new(),
        }
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        if self.project.name.trim().is_empty() {
            return Err(CoreError::InvalidManifest(
                "project.name must not be empty".to_owned(),
            ));
        }

        if self.output.languages.is_empty() {
            return Err(CoreError::InvalidManifest(
                "output.languages must include at least one language".to_owned(),
            ));
        }

        validate_relative_path("output.directory", &self.output.directory, None)?;
        validate_relative_path(
            "sidecars.slides_dir",
            &self.sidecars.slides_dir,
            Some("assets"),
        )?;

        let mut languages = BTreeSet::new();
        for language in &self.output.languages {
            if !languages.insert(language.clone()) {
                return Err(CoreError::InvalidManifest(format!(
                    "output.languages contains duplicate language `{language}`"
                )));
            }
        }

        if !languages.contains(&self.input.language) {
            return Err(CoreError::InvalidManifest(format!(
                "output.languages must include the input language `{}`",
                self.input.language
            )));
        }

        if let Some(model) = &self.openai.translation_model
            && model.trim().is_empty()
        {
            return Err(CoreError::InvalidManifest(
                "openai.translation_model must not be empty when present".to_owned(),
            ));
        }

        if self.openai.tts_model.trim().is_empty() {
            return Err(CoreError::InvalidManifest(
                "openai.tts_model must not be empty".to_owned(),
            ));
        }

        if self.openai.voice.trim().is_empty() {
            return Err(CoreError::InvalidManifest(
                "openai.voice must not be empty".to_owned(),
            ));
        }

        for (language, config) in &self.openai.per_language {
            if !languages.contains(language) {
                return Err(CoreError::InvalidManifest(format!(
                    "openai.per_language contains language `{language}` that is not in output.languages"
                )));
            }

            if let Some(voice) = &config.voice
                && voice.trim().is_empty()
            {
                return Err(CoreError::InvalidManifest(format!(
                    "openai.per_language[{language}].voice must not be empty when present"
                )));
            }
        }

        let mut slide_ids = BTreeSet::new();
        let mut asset_ids = BTreeSet::new();

        for (index, slide) in self.slides.iter().enumerate() {
            if !slide_ids.insert(slide.id.clone()) {
                return Err(CoreError::InvalidManifest(format!(
                    "slides[{index}].id `{}` is duplicated",
                    slide.id
                )));
            }

            if !asset_ids.insert(slide.asset.id.clone()) {
                return Err(CoreError::InvalidManifest(format!(
                    "slides[{index}].asset.id `{}` is duplicated",
                    slide.asset.id
                )));
            }

            validate_relative_path(
                &format!("slides[{index}].asset.path"),
                &slide.asset.path,
                Some("assets"),
            )?;
            validate_narration(&format!("slides[{index}].narration"), &slide.narration)?;
        }

        let mut segment_ids = BTreeSet::new();
        for (index, item) in self.timeline.iter().enumerate() {
            match item {
                TimelineItem::Slide { id, slide } => {
                    if !segment_ids.insert(id.clone()) {
                        return Err(CoreError::InvalidManifest(format!(
                            "timeline[{index}].id `{id}` is duplicated"
                        )));
                    }

                    if !slide_ids.contains(slide) {
                        return Err(CoreError::InvalidManifest(format!(
                            "timeline[{index}].slide references unknown slide `{slide}`"
                        )));
                    }
                }
                TimelineItem::SourceClip(clip) => {
                    if !segment_ids.insert(clip.id.clone()) {
                        return Err(CoreError::InvalidManifest(format!(
                            "timeline[{index}].id `{}` is duplicated",
                            clip.id
                        )));
                    }

                    validate_relative_path(
                        &format!("timeline[{index}].path"),
                        &clip.path,
                        Some("assets"),
                    )?;
                    if !is_supported_timeline_video_path(&clip.path) {
                        return Err(CoreError::InvalidManifest(format!(
                            "timeline[{index}].path `{}` must reference a supported video asset",
                            clip.path
                        )));
                    }

                    if let Some(trim) = &clip.trim
                        && trim.end <= trim.start
                    {
                        return Err(CoreError::InvalidManifest(format!(
                            "timeline[{index}].trim.end must be greater than trim.start"
                        )));
                    }

                    validate_narration(&format!("timeline[{index}].narration"), &clip.narration)?;
                }
            }
        }

        Ok(())
    }

    pub fn segment_specs(&self) -> Result<Vec<SegmentSpec>, CoreError> {
        if self.timeline.is_empty() {
            return self
                .slides
                .iter()
                .cloned()
                .map(|slide| {
                    Ok(SegmentSpec::Slide {
                        id: SegmentId::new(slide.id.as_str())?,
                        slide,
                    })
                })
                .collect();
        }

        let slide_map = self
            .slides
            .iter()
            .cloned()
            .map(|slide| (slide.id.clone(), slide))
            .collect::<BTreeMap<_, _>>();

        self.timeline
            .iter()
            .map(|item| match item {
                TimelineItem::Slide { id, slide } => {
                    let slide = slide_map.get(slide).cloned().ok_or_else(|| {
                        CoreError::InvalidManifest(format!(
                            "timeline item `{id}` references unknown slide `{slide}`"
                        ))
                    })?;
                    Ok(SegmentSpec::Slide {
                        id: id.clone(),
                        slide,
                    })
                }
                TimelineItem::SourceClip(clip) => Ok(SegmentSpec::SourceClip(clip.clone())),
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectMetadata {
    pub name: String,
    #[serde(default = "default_manifest_version")]
    pub manifest_version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    #[serde(default)]
    pub ownership: WorkspaceOwnership,
    #[serde(default)]
    pub import_mode: ImportMode,
    #[serde(default)]
    pub cache_mode: CacheMode,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            ownership: WorkspaceOwnership::default(),
            import_mode: ImportMode::default(),
            cache_mode: CacheMode::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WorkspaceOwnership {
    #[default]
    ProjectOwned,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ImportMode {
    #[default]
    Copy,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CacheMode {
    #[default]
    ProjectLocal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SidecarConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub sync_mode: SyncMode,
    #[serde(default = "default_slides_dir")]
    pub slides_dir: String,
}

impl Default for SidecarConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            sync_mode: SyncMode::default(),
            slides_dir: default_slides_dir(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SyncMode {
    #[default]
    Explicit,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InputConfig {
    pub language: LanguageTag,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OutputConfig {
    #[serde(default)]
    pub languages: Vec<LanguageTag>,
    #[serde(default = "default_output_dir")]
    pub directory: String,
    #[serde(default)]
    pub primary_format: OutputFormat,
}

impl Default for OutputConfig {
    fn default() -> Self {
        Self {
            languages: Vec::new(),
            directory: default_output_dir(),
            primary_format: OutputFormat::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TimingConfig {
    #[serde(default)]
    pub media_alignment: MediaAlignment,
}

impl Default for TimingConfig {
    fn default() -> Self {
        Self {
            media_alignment: MediaAlignment::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MediaAlignment {
    #[default]
    Video,
    Slide,
}

impl MediaAlignment {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Slide => "slide",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct MediaTimestamp(u64);

impl MediaTimestamp {
    pub fn new(value: impl AsRef<str>) -> Result<Self, CoreError> {
        Self::try_from(value.as_ref().to_owned()).map_err(CoreError::InvalidManifest)
    }

    pub const fn as_millis(self) -> u64 {
        self.0
    }

    pub fn as_seconds_f64(self) -> f64 {
        self.0 as f64 / 1_000.0
    }

    pub fn as_ffmpeg(self) -> String {
        let hours = self.0 / 3_600_000;
        let minutes = (self.0 % 3_600_000) / 60_000;
        let seconds = (self.0 % 60_000) / 1_000;
        let millis = self.0 % 1_000;
        format!("{hours:02}:{minutes:02}:{seconds:02}.{millis:03}")
    }
}

impl TryFrom<String> for MediaTimestamp {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        parse_media_timestamp(&value).map(Self)
    }
}

impl From<MediaTimestamp> for String {
    fn from(value: MediaTimestamp) -> Self {
        value.as_ffmpeg()
    }
}

impl fmt::Display for MediaTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_ffmpeg())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    #[default]
    Mp4,
    Webm,
    Gif,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OpenAiConfig {
    #[serde(default)]
    pub translation_model: Option<String>,
    #[serde(default = "default_tts_model")]
    pub tts_model: String,
    #[serde(default = "default_tts_voice")]
    pub voice: String,
    #[serde(default)]
    pub speed: SpeechSpeed,
    #[serde(default)]
    pub per_language: BTreeMap<LanguageTag, TtsLanguageConfig>,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            translation_model: None,
            tts_model: default_tts_model(),
            voice: default_tts_voice(),
            speed: SpeechSpeed::default(),
            per_language: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct TtsLanguageConfig {
    #[serde(default)]
    pub voice: Option<String>,
    #[serde(default)]
    pub speed: Option<SpeechSpeed>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(try_from = "f32", into = "f32")]
pub struct SpeechSpeed(u16);

impl SpeechSpeed {
    const MIN_MILLIS: u16 = 250;
    const MAX_MILLIS: u16 = 4_000;
    const DEFAULT_MILLIS: u16 = 1_000;

    pub fn new(value: f32) -> Result<Self, CoreError> {
        Self::try_from(value).map_err(CoreError::InvalidManifest)
    }

    pub fn as_f32(self) -> f32 {
        self.0 as f32 / 1_000.0
    }

    pub fn fixed_key(self) -> String {
        format!("{:.3}", self.as_f32())
    }
}

impl Default for SpeechSpeed {
    fn default() -> Self {
        Self(Self::DEFAULT_MILLIS)
    }
}

impl TryFrom<f32> for SpeechSpeed {
    type Error = String;

    fn try_from(value: f32) -> Result<Self, Self::Error> {
        if !value.is_finite() {
            return Err("openai.speed must be a finite number".to_owned());
        }

        let millis = (value * 1_000.0).round() as i32;
        if !(Self::MIN_MILLIS as i32..=Self::MAX_MILLIS as i32).contains(&millis) {
            return Err("openai.speed must be between 0.25 and 4.0".to_owned());
        }

        Ok(Self(millis as u16))
    }
}

impl From<SpeechSpeed> for f32 {
    fn from(value: SpeechSpeed) -> Self {
        value.as_f32()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SlideSpec {
    pub id: SlideId,
    pub asset: AssetRef,
    #[serde(default)]
    pub narration: SlideNarration,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TimelineItem {
    Slide { id: SegmentId, slide: SlideId },
    SourceClip(SourceClipSpec),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SourceClipSpec {
    pub id: SegmentId,
    pub path: String,
    #[serde(default)]
    pub trim: Option<ClipTrim>,
    #[serde(default)]
    pub narration: SlideNarration,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ClipTrim {
    pub start: MediaTimestamp,
    pub end: MediaTimestamp,
}

impl ClipTrim {
    pub fn duration_seconds(self) -> f64 {
        (self.end.as_millis() - self.start.as_millis()) as f64 / 1_000.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SegmentSpec {
    Slide { id: SegmentId, slide: SlideSpec },
    SourceClip(SourceClipSpec),
}

impl SegmentSpec {
    pub fn id(&self) -> &SegmentId {
        match self {
            Self::Slide { id, .. } => id,
            Self::SourceClip(clip) => &clip.id,
        }
    }

    pub fn narration(&self) -> Option<&SlideNarration> {
        match self {
            Self::Slide { slide, .. } => Some(&slide.narration),
            Self::SourceClip(clip) => Some(&clip.narration),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    pub id: AssetId,
    pub kind: AssetKind,
    pub path: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AssetKind {
    Image,
    Video,
    Pdf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct SlideNarration {
    #[serde(default)]
    pub source_text: Option<String>,
    #[serde(default)]
    pub text_overrides: BTreeMap<LanguageTag, String>,
    #[serde(default)]
    pub audio_overrides: BTreeMap<LanguageTag, String>,
}

fn validate_narration(field_prefix: &str, narration: &SlideNarration) -> Result<(), CoreError> {
    if let Some(text) = &narration.source_text
        && text.trim().is_empty()
    {
        return Err(CoreError::InvalidManifest(format!(
            "{field_prefix}.source_text must not be empty when present"
        )));
    }

    for (language, text_override) in &narration.text_overrides {
        if text_override.trim().is_empty() {
            return Err(CoreError::InvalidManifest(format!(
                "{field_prefix}.text_overrides[{language}] must not be empty"
            )));
        }
    }

    for (language, audio_override_path) in &narration.audio_overrides {
        validate_relative_path(
            &format!("{field_prefix}.audio_overrides[{language}]"),
            audio_override_path,
            Some("assets"),
        )?;
    }

    Ok(())
}

fn is_supported_timeline_video_path(path: &str) -> bool {
    matches!(
        Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase()),
        Some(extension)
            if extension == "mp4"
                || extension == "mov"
                || extension == "mkv"
                || extension == "webm"
    )
}

fn parse_media_timestamp(value: &str) -> Result<u64, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("timestamp must not be empty".to_owned());
    }

    let parts = trimmed.split(':').collect::<Vec<_>>();
    if parts.is_empty() || parts.len() > 3 {
        return Err(format!("invalid timestamp `{trimmed}`"));
    }

    let parse_component = |component: &str| {
        component
            .parse::<u64>()
            .map_err(|_| format!("invalid timestamp `{trimmed}`"))
    };

    let seconds_part = parts.last().copied().unwrap_or_default();
    let (whole_seconds, millis) = if let Some((seconds, fraction)) = seconds_part.split_once('.') {
        let whole_seconds = seconds
            .parse::<u64>()
            .map_err(|_| format!("invalid timestamp `{trimmed}`"))?;
        let mut millis = fraction.chars().take(3).collect::<String>();
        while millis.len() < 3 {
            millis.push('0');
        }
        let millis = millis
            .parse::<u64>()
            .map_err(|_| format!("invalid timestamp `{trimmed}`"))?;
        (whole_seconds, millis)
    } else {
        (
            seconds_part
                .parse::<u64>()
                .map_err(|_| format!("invalid timestamp `{trimmed}`"))?,
            0,
        )
    };

    let minutes = if parts.len() >= 2 {
        parse_component(parts[parts.len() - 2])?
    } else {
        0
    };
    let hours = if parts.len() == 3 {
        parse_component(parts[0])?
    } else {
        0
    };

    Ok(hours * 3_600_000 + minutes * 60_000 + whole_seconds * 1_000 + millis)
}

fn validate_relative_path(
    field: &str,
    value: &str,
    expected_root: Option<&str>,
) -> Result<(), CoreError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidManifest(format!(
            "{field} must not be empty"
        )));
    }

    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(CoreError::InvalidManifest(format!(
            "{field} must be a relative workspace path"
        )));
    }

    let components: Vec<_> = path.components().collect();
    if components.is_empty() {
        return Err(CoreError::InvalidManifest(format!(
            "{field} must not be empty"
        )));
    }

    if components.iter().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::CurDir | Component::RootDir | Component::Prefix(_)
        )
    }) {
        return Err(CoreError::InvalidManifest(format!(
            "{field} must not escape the project workspace"
        )));
    }

    if let Some(expected_root) = expected_root {
        let first_component = components
            .first()
            .and_then(|component| match component {
                Component::Normal(component) => component.to_str(),
                _ => None,
            })
            .unwrap_or_default();

        if first_component != expected_root {
            return Err(CoreError::InvalidManifest(format!(
                "{field} must live under `{expected_root}/...`"
            )));
        }
    }

    Ok(())
}

const fn default_manifest_version() -> u32 {
    1
}

fn default_true() -> bool {
    true
}

fn default_slides_dir() -> String {
    "assets/slides".to_owned()
}

fn default_output_dir() -> String {
    "out".to_owned()
}

fn default_tts_model() -> String {
    "tts-1-hd".to_owned()
}

fn default_tts_voice() -> String {
    "alloy".to_owned()
}

#[cfg(test)]
mod tests {
    use proptest::{collection, option, prelude::*};

    use crate::{AssetId, LanguageTag, SlideId};

    use super::{
        AssetKind, AssetRef, ClipTrim, MediaAlignment, MediaTimestamp, ProjectManifest, SegmentId,
        SegmentSpec, SlideNarration, SlideSpec, SourceClipSpec, SpeechSpeed, TimelineItem,
        TtsLanguageConfig,
    };

    fn make_slide(index: usize) -> SlideSpec {
        SlideSpec {
            id: SlideId::new(format!("slide_{index}")).expect("valid slide id"),
            asset: AssetRef {
                id: AssetId::new(format!("asset_{index}")).expect("valid asset id"),
                kind: AssetKind::Image,
                path: format!("assets/slides/{index}.png"),
            },
            narration: SlideNarration::default(),
        }
    }

    #[test]
    fn starter_manifest_is_valid() {
        ProjectManifest::starter("Demo")
            .validate()
            .expect("starter manifest should be valid");
    }

    #[test]
    fn starter_manifest_defaults_video_media_alignment() {
        assert_eq!(
            ProjectManifest::starter("Demo").timing.media_alignment,
            MediaAlignment::Video
        );
    }

    #[test]
    fn duplicate_slide_ids_are_rejected() {
        let mut manifest = ProjectManifest::starter("Demo");
        let slide = make_slide(0);
        manifest.slides.push(slide.clone());
        manifest.slides.push(slide);

        assert!(manifest.validate().is_err());
    }

    #[test]
    fn output_languages_must_include_input_language() {
        let mut manifest = ProjectManifest::starter("Demo");
        manifest.output.languages = vec![LanguageTag::new("fr").expect("valid language tag")];

        assert!(manifest.validate().is_err());
    }

    #[test]
    fn slide_assets_must_stay_inside_assets_directory() {
        let mut manifest = ProjectManifest::starter("Demo");
        let mut slide = make_slide(0);
        slide.asset.path = "../slides/cover.png".to_owned();
        manifest.slides.push(slide);

        assert!(manifest.validate().is_err());
    }

    #[test]
    fn audio_override_paths_must_stay_inside_assets_directory() {
        let mut manifest = ProjectManifest::starter("Demo");
        let mut slide = make_slide(0);
        slide.narration.audio_overrides.insert(
            LanguageTag::new("en").expect("valid language tag"),
            "cache/audio/cover.mp3".to_owned(),
        );
        manifest.slides.push(slide);

        assert!(manifest.validate().is_err());
    }

    #[test]
    fn openai_per_language_must_reference_an_output_language() {
        let mut manifest = ProjectManifest::starter("Demo");
        manifest.openai.per_language.insert(
            LanguageTag::new("fr").expect("valid language tag"),
            TtsLanguageConfig {
                voice: Some("nova".to_owned()),
                speed: None,
            },
        );

        assert!(manifest.validate().is_err());
    }

    #[test]
    fn speech_speed_must_stay_within_openai_bounds() {
        assert!(SpeechSpeed::new(0.24).is_err());
        assert!(SpeechSpeed::new(4.01).is_err());
        assert_eq!(
            SpeechSpeed::new(1.25).expect("valid speed").fixed_key(),
            "1.250"
        );
    }

    #[test]
    fn timeline_segment_specs_follow_explicit_order() {
        let mut manifest = ProjectManifest::starter("Demo");
        let slide0 = make_slide(0);
        let slide1 = make_slide(1);
        let trim = ClipTrim {
            start: MediaTimestamp::try_from("00:00:01.000".to_owned()).expect("valid timestamp"),
            end: MediaTimestamp::try_from("00:00:03.500".to_owned()).expect("valid timestamp"),
        };
        manifest.slides = vec![slide0.clone(), slide1.clone()];
        manifest.timeline = vec![
            TimelineItem::SourceClip(SourceClipSpec {
                id: SegmentId::new("clip-segment").expect("valid segment id"),
                path: "assets/clips/clip.mp4".to_owned(),
                trim: Some(trim),
                narration: SlideNarration::default(),
            }),
            TimelineItem::Slide {
                id: SegmentId::new("slide-1-segment").expect("valid segment id"),
                slide: slide1.id.clone(),
            },
            TimelineItem::Slide {
                id: SegmentId::new("slide-0-segment").expect("valid segment id"),
                slide: slide0.id.clone(),
            },
        ];

        let segments = manifest.segment_specs().expect("timeline should expand");

        assert!(matches!(
            &segments[0],
            SegmentSpec::SourceClip(clip)
                if clip.id.as_str() == "clip-segment" && clip.trim == Some(trim)
        ));
        assert!(matches!(
            &segments[1],
            SegmentSpec::Slide { id, slide } if id.as_str() == "slide-1-segment" && slide.id == slide1.id
        ));
        assert!(matches!(
            &segments[2],
            SegmentSpec::Slide { id, slide } if id.as_str() == "slide-0-segment" && slide.id == slide0.id
        ));
    }

    #[test]
    fn timeline_source_clip_trim_must_increase() {
        let mut manifest = ProjectManifest::starter("Demo");
        manifest.timeline = vec![TimelineItem::SourceClip(SourceClipSpec {
            id: SegmentId::new("clip-segment").expect("valid segment id"),
            path: "assets/clips/clip.mp4".to_owned(),
            trim: Some(ClipTrim {
                start: MediaTimestamp::try_from("00:00:03.000".to_owned())
                    .expect("valid timestamp"),
                end: MediaTimestamp::try_from("00:00:03.000".to_owned()).expect("valid timestamp"),
            }),
            narration: SlideNarration::default(),
        })];

        assert!(manifest.validate().is_err());
    }

    fn language_tag_strategy() -> impl Strategy<Value = LanguageTag> {
        "[a-z]{2}(-[a-z0-9]{2,4}){0,2}".prop_map(|value| {
            LanguageTag::new(value).expect("generated language tag must be valid")
        })
    }

    proptest! {
        #[test]
        fn valid_manifests_roundtrip_through_yaml(
            project_name in "[A-Za-z0-9][A-Za-z0-9 _-]{0,23}",
            extra_languages in collection::btree_set(
                language_tag_strategy().prop_filter("must differ from input language", |tag| tag.as_str() != "en"),
                0..4
            ),
            slide_specs in collection::vec(
                (
                    "[a-z0-9_-]{1,12}",
                    0u8..3,
                    option::of("[A-Za-z0-9][A-Za-z0-9 ,.?!-]{0,31}"),
                    any::<bool>(),
                    any::<bool>(),
                ),
                0..5
            ),
        ) {
            let input_language = LanguageTag::new("en").expect("input language must be valid");
            let mut manifest = ProjectManifest::starter(project_name);
            manifest.output.languages = std::iter::once(input_language.clone())
                .chain(extra_languages.into_iter())
                .collect();
            if manifest.output.languages.iter().any(|language| language.as_str() == "fr") {
                manifest.openai.per_language.insert(
                    LanguageTag::new("fr").expect("valid language tag"),
                    TtsLanguageConfig {
                        voice: Some("nova".to_owned()),
                        speed: Some(SpeechSpeed::new(1.25).expect("valid speed")),
                    },
                );
            }

            manifest.slides = slide_specs
                .into_iter()
                .enumerate()
                .map(|(index, (stem, kind_index, source_text, with_text_override, with_audio_override))| {
                    let kind = match kind_index {
                        0 => AssetKind::Image,
                        1 => AssetKind::Video,
                        _ => AssetKind::Pdf,
                    };
                    let extension = match kind {
                        AssetKind::Image => "png",
                        AssetKind::Video => "mp4",
                        AssetKind::Pdf => "pdf",
                    };

                    let mut narration = SlideNarration {
                        source_text,
                        ..SlideNarration::default()
                    };

                    if with_text_override {
                        narration.text_overrides.insert(
                            LanguageTag::new("fr").expect("valid language tag"),
                            format!("override-{index}"),
                        );
                    }

                    if with_audio_override {
                        narration.audio_overrides.insert(
                            LanguageTag::new("en").expect("valid language tag"),
                            format!("assets/audio/{index}.mp3"),
                        );
                    }

                    SlideSpec {
                        id: SlideId::new(format!("slide_{index}")).expect("valid slide id"),
                        asset: AssetRef {
                            id: AssetId::new(format!("asset_{index}")).expect("valid asset id"),
                            kind,
                            path: format!("assets/slides/{stem}.{extension}"),
                        },
                        narration,
                    }
                })
                .collect();

            manifest.validate().expect("generated manifest should be valid");

            let yaml = serde_yaml::to_string(&manifest).expect("serialize manifest to yaml");
            let round_trip: ProjectManifest = serde_yaml::from_str(&yaml).expect("deserialize manifest from yaml");

            prop_assert_eq!(round_trip.clone(), manifest);
            prop_assert!(round_trip.validate().is_ok());
        }

        #[test]
        fn invalid_slide_paths_are_rejected(
            leaf in "[a-z0-9_-]{1,12}",
            extension in prop_oneof![Just("png"), Just("mp4"), Just("pdf")]
        ) {
            let mut manifest = ProjectManifest::starter("Demo");
            let mut slide = make_slide(0);
            slide.asset.path = format!("slides/{leaf}.{extension}");
            manifest.slides.push(slide);

            prop_assert!(manifest.validate().is_err());
        }
    }
}
