use std::{
    fs,
    path::{Path, PathBuf},
};

use blake3::Hasher;
use rscreator_core::{AssetKind, ClipTrim, LanguageTag, SegmentId, SlideId, SpeechSpeed};
use serde::{Deserialize, Serialize};

use crate::{EngineError, LoadedProject, ProjectStore};

#[derive(Debug, Clone)]
pub struct NarrationRequest {
    project_root: PathBuf,
}

impl NarrationRequest {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            project_root: root.as_ref().to_path_buf(),
        }
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranslationRequest {
    pub text: String,
    pub target_language: LanguageTag,
    pub model: Option<String>,
}

impl TranslationRequest {
    fn cache_key(&self) -> String {
        let mut hasher = Hasher::new();
        hasher.update(self.text.as_bytes());
        hasher.update(self.target_language.as_str().as_bytes());
        hasher.update(self.model.as_deref().unwrap_or_default().as_bytes());
        hasher.finalize().to_hex().to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechRequest {
    pub text: String,
    pub language: LanguageTag,
    pub model: String,
    pub voice: String,
    pub speed: SpeechSpeed,
}

impl SpeechRequest {
    fn cache_key(&self) -> String {
        let mut hasher = Hasher::new();
        hasher.update(self.text.as_bytes());
        hasher.update(self.language.as_str().as_bytes());
        hasher.update(self.model.as_bytes());
        hasher.update(self.voice.as_bytes());
        hasher.update(self.speed.fixed_key().as_bytes());
        hasher.finalize().to_hex().to_string()
    }
}

pub trait Translator: Send + Sync {
    fn translate(&self, request: &TranslationRequest) -> Result<String, EngineError>;
}

pub trait SpeechSynthesizer: Send + Sync {
    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>, EngineError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NarrationResolution {
    pub project_root: PathBuf,
    pub manifest_path: PathBuf,
    pub languages: Vec<LanguageNarration>,
    pub translated_count: usize,
    pub translation_cache_hits: usize,
    pub synthesized_count: usize,
    pub synthesis_cache_hits: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageNarration {
    pub language: LanguageTag,
    pub segments: Vec<ResolvedSegmentNarration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSegmentNarration {
    pub segment_id: SegmentId,
    pub source: ResolvedSegmentSource,
    pub text: ResolvedText,
    pub audio: Option<ResolvedAudio>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ResolvedSegmentSource {
    Slide {
        slide_id: SlideId,
        asset_kind: AssetKind,
        asset_path: PathBuf,
    },
    SourceClip {
        path: PathBuf,
        trim: Option<ClipTrim>,
    },
}

impl ResolvedSegmentSource {
    pub fn asset_path(&self) -> &Path {
        match self {
            Self::Slide { asset_path, .. } => asset_path,
            Self::SourceClip { path, .. } => path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ResolvedText {
    None,
    Source { text: String },
    Override { text: String },
    Translated { text: String, cache_hit: bool },
}

impl ResolvedText {
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Source { text } | Self::Override { text } | Self::Translated { text, .. } => {
                Some(text.as_str())
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ResolvedAudio {
    Prerecorded { path: PathBuf },
    Synthesized { path: PathBuf, cache_hit: bool },
}

pub(crate) fn resolve_narration_with_store<S, T, U>(
    store: &S,
    request: &NarrationRequest,
    translator: &T,
    synthesizer: &U,
) -> Result<NarrationResolution, EngineError>
where
    S: ProjectStore,
    T: Translator,
    U: SpeechSynthesizer,
{
    let project = store.load(request.project_root())?;
    resolve_narration_for_project(&project, translator, synthesizer)
}

pub(crate) fn resolve_narration_for_project<T, U>(
    project: &LoadedProject,
    translator: &T,
    synthesizer: &U,
) -> Result<NarrationResolution, EngineError>
where
    T: Translator,
    U: SpeechSynthesizer,
{
    let mut languages = Vec::new();
    let segment_specs = project.manifest.segment_specs()?;

    for language in &project.manifest.output.languages {
        let segments = segment_specs
            .iter()
            .map(|segment| resolve_segment(project, segment, language, translator, synthesizer))
            .collect::<Result<Vec<_>, EngineError>>()?;
        languages.push(LanguageNarration {
            language: language.clone(),
            segments,
        });
    }

    let mut translated_count = 0;
    let mut translation_cache_hits = 0;
    let mut synthesized_count = 0;
    let mut synthesis_cache_hits = 0;

    for language in &languages {
        for segment in &language.segments {
            if let ResolvedText::Translated { cache_hit, .. } = &segment.text {
                if *cache_hit {
                    translation_cache_hits += 1;
                } else {
                    translated_count += 1;
                }
            }

            if let Some(ResolvedAudio::Synthesized { cache_hit, .. }) = &segment.audio {
                if *cache_hit {
                    synthesis_cache_hits += 1;
                } else {
                    synthesized_count += 1;
                }
            }
        }
    }

    Ok(NarrationResolution {
        project_root: project.workspace.root().to_path_buf(),
        manifest_path: project.workspace.manifest_path(),
        languages,
        translated_count,
        translation_cache_hits,
        synthesized_count,
        synthesis_cache_hits,
    })
}

fn resolve_segment<T, U>(
    project: &LoadedProject,
    segment: &rscreator_core::SegmentSpec,
    language: &LanguageTag,
    translator: &T,
    synthesizer: &U,
) -> Result<ResolvedSegmentNarration, EngineError>
where
    T: Translator,
    U: SpeechSynthesizer,
{
    let (segment_id, source, narration) = match segment {
        rscreator_core::SegmentSpec::Slide { id, slide } => {
            let asset_path =
                resolve_manifest_asset_path(project.workspace.root(), &slide.asset.path)?;
            (
                id.clone(),
                ResolvedSegmentSource::Slide {
                    slide_id: slide.id.clone(),
                    asset_kind: slide.asset.kind,
                    asset_path,
                },
                &slide.narration,
            )
        }
        rscreator_core::SegmentSpec::SourceClip(clip) => {
            let asset_path = resolve_manifest_asset_path(project.workspace.root(), &clip.path)?;
            (
                clip.id.clone(),
                ResolvedSegmentSource::SourceClip {
                    path: asset_path,
                    trim: clip.trim,
                },
                &clip.narration,
            )
        }
    };

    let asset_path = source.asset_path().to_path_buf();
    if !asset_path.exists() {
        return Err(EngineError::MissingAsset(asset_path));
    }

    let label = match &source {
        ResolvedSegmentSource::Slide { slide_id, .. } => slide_id.as_str().to_owned(),
        ResolvedSegmentSource::SourceClip { .. } => segment_id.as_str().to_owned(),
    };

    let text = resolve_text(project, narration, language, translator)?;
    let audio = resolve_audio(
        project,
        narration,
        language,
        &text,
        synthesizer,
        !matches!(source, ResolvedSegmentSource::SourceClip { .. }),
        &label,
    )?;

    Ok(ResolvedSegmentNarration {
        segment_id,
        source,
        text,
        audio,
    })
}

fn resolve_text<T>(
    project: &LoadedProject,
    narration: &rscreator_core::SlideNarration,
    language: &LanguageTag,
    translator: &T,
) -> Result<ResolvedText, EngineError>
where
    T: Translator,
{
    if let Some(text) = narration.text_overrides.get(language) {
        return Ok(ResolvedText::Override { text: text.clone() });
    }

    if language == &project.manifest.input.language {
        if let Some(text) = &narration.source_text {
            return Ok(ResolvedText::Source { text: text.clone() });
        }
        return Ok(ResolvedText::None);
    }

    let Some(source_text) = &narration.source_text else {
        return Ok(ResolvedText::None);
    };

    let translation_request = TranslationRequest {
        text: source_text.clone(),
        target_language: language.clone(),
        model: project.manifest.openai.translation_model.clone(),
    };
    let translation_cache_path = translation_cache_path(
        &project.workspace,
        &translation_request.target_language,
        &translation_request,
    );

    if let Some(cached_translation) = read_cached_text(&translation_cache_path)? {
        return Ok(ResolvedText::Translated {
            text: cached_translation,
            cache_hit: true,
        });
    }

    let translated_text = translator.translate(&translation_request)?;
    if translated_text.trim().is_empty() {
        return Err(EngineError::Provider {
            kind: "translation",
            message: format!(
                "translator returned empty text for segment and language `{language}`"
            ),
        });
    }

    write_cached_text(&translation_cache_path, &translated_text)?;
    Ok(ResolvedText::Translated {
        text: translated_text,
        cache_hit: false,
    })
}

fn resolve_audio<U>(
    project: &LoadedProject,
    narration: &rscreator_core::SlideNarration,
    language: &LanguageTag,
    text: &ResolvedText,
    synthesizer: &U,
    require_audio: bool,
    label: &str,
) -> Result<Option<ResolvedAudio>, EngineError>
where
    U: SpeechSynthesizer,
{
    if let Some(path) = narration.audio_overrides.get(language) {
        let resolved_path = resolve_manifest_asset_path(project.workspace.root(), path)?;
        if !resolved_path.exists() {
            return Err(EngineError::MissingAsset(resolved_path));
        }
        return Ok(Some(ResolvedAudio::Prerecorded {
            path: resolved_path,
        }));
    }

    let Some(text) = text.text() else {
        if require_audio {
            return Err(EngineError::InvalidNarration(format!(
                "segment `{label}` has no audio override or usable text for language `{language}`"
            )));
        }
        return Ok(None);
    };

    let speech_request = SpeechRequest {
        text: text.to_owned(),
        language: language.clone(),
        model: project.manifest.openai.tts_model.clone(),
        voice: project
            .manifest
            .openai
            .per_language
            .get(language)
            .and_then(|config| config.voice.clone())
            .unwrap_or_else(|| project.manifest.openai.voice.clone()),
        speed: project
            .manifest
            .openai
            .per_language
            .get(language)
            .and_then(|config| config.speed)
            .unwrap_or(project.manifest.openai.speed),
    };
    let audio_cache_path = speech_cache_path(&project.workspace, language, &speech_request);

    if cached_audio_exists(&audio_cache_path)? {
        return Ok(Some(ResolvedAudio::Synthesized {
            path: audio_cache_path,
            cache_hit: true,
        }));
    }

    let synthesized_audio = synthesizer.synthesize(&speech_request)?;
    if synthesized_audio.is_empty() {
        return Err(EngineError::Provider {
            kind: "speech",
            message: format!(
                "speech synthesizer returned empty audio for segment `{label}` and language `{language}`"
            ),
        });
    }
    write_cached_bytes(&audio_cache_path, &synthesized_audio)?;

    Ok(Some(ResolvedAudio::Synthesized {
        path: audio_cache_path,
        cache_hit: false,
    }))
}

fn resolve_manifest_asset_path(root: &Path, manifest_path: &str) -> Result<PathBuf, EngineError> {
    let path = root.join(manifest_path);
    Ok(path)
}

fn translation_cache_path(
    workspace: &rscreator_core::WorkspacePaths,
    language: &LanguageTag,
    request: &TranslationRequest,
) -> PathBuf {
    workspace
        .translation_cache_dir()
        .join(language.as_str())
        .join(format!("{}.txt", request.cache_key()))
}

fn speech_cache_path(
    workspace: &rscreator_core::WorkspacePaths,
    language: &LanguageTag,
    request: &SpeechRequest,
) -> PathBuf {
    workspace
        .tts_cache_dir()
        .join(language.as_str())
        .join(format!("{}.mp3", request.cache_key()))
}

fn read_cached_text(path: &Path) -> Result<Option<String>, EngineError> {
    if !path.exists() {
        return Ok(None);
    }
    let cached = fs::read_to_string(path).map_err(|source| EngineError::ReadCacheFile {
        path: path.to_path_buf(),
        source,
    })?;
    let cached = cached.trim().to_owned();
    if cached.is_empty() {
        return Ok(None);
    }
    Ok(Some(cached))
}

fn cached_audio_exists(path: &Path) -> Result<bool, EngineError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(EngineError::ReadCacheFile {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    Ok(metadata.len() > 0)
}

fn write_cached_text(path: &Path, content: &str) -> Result<(), EngineError> {
    write_cached_bytes(path, content.as_bytes())
}

fn write_cached_bytes(path: &Path, content: &[u8]) -> Result<(), EngineError> {
    let parent = path.parent().ok_or_else(|| {
        EngineError::InvalidNarration(format!("cache path `{}` has no parent", path.display()))
    })?;
    fs::create_dir_all(parent).map_err(|source| EngineError::CreateCacheDirectory {
        path: parent.to_path_buf(),
        source,
    })?;
    fs::write(path, content).map_err(|source| EngineError::WriteCacheFile {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Mutex};

    use tempfile::tempdir;

    use rscreator_core::{
        ClipTrim, LanguageTag, MediaTimestamp, ProjectManifest, SegmentId, SlideNarration,
        SourceClipSpec, SpeechSpeed, TimelineItem, TtsLanguageConfig,
    };

    use crate::{EngineError, ProjectRepository};

    use super::{
        NarrationRequest, ResolvedAudio, ResolvedText, SpeechRequest, SpeechSynthesizer,
        TranslationRequest, Translator, resolve_narration_with_store,
    };

    #[derive(Default)]
    struct MockTranslator {
        calls: Mutex<Vec<TranslationRequest>>,
    }

    impl Translator for MockTranslator {
        fn translate(&self, request: &TranslationRequest) -> Result<String, EngineError> {
            self.calls
                .lock()
                .expect("lock translator")
                .push(request.clone());
            Ok(format!(
                "translated:{}:{}",
                request.target_language, request.text
            ))
        }
    }

    #[derive(Default)]
    struct MockSpeechSynthesizer {
        calls: Mutex<Vec<SpeechRequest>>,
    }

    impl SpeechSynthesizer for MockSpeechSynthesizer {
        fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>, EngineError> {
            self.calls
                .lock()
                .expect("lock synthesizer")
                .push(request.clone());
            Ok(format!("audio:{}", request.text).into_bytes())
        }
    }

    fn setup_project() -> (tempfile::TempDir, ProjectManifest) {
        let temp_dir = tempdir().expect("create tempdir");
        let mut manifest = ProjectManifest::starter("Demo");
        manifest
            .output
            .languages
            .push(LanguageTag::new("fr").expect("secondary language should be valid"));

        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        (temp_dir, manifest)
    }

    #[test]
    fn narration_resolution_prefers_prerecorded_audio_and_text_overrides() {
        let (temp_dir, mut manifest) = setup_project();
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("cover.png"), "image").expect("write slide");
        fs::write(slides_dir.join("cover-en.wav"), "audio").expect("write source audio");
        fs::write(slides_dir.join("cover-fr.wav"), "audio").expect("write translated audio");
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("cover").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("cover-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Image,
                path: "assets/slides/cover.png".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                source_text: Some("Hello".to_owned()),
                text_overrides: [(
                    LanguageTag::new("fr").expect("valid language"),
                    "Bonjour".to_owned(),
                )]
                .into_iter()
                .collect(),
                audio_overrides: [
                    (
                        LanguageTag::new("en").expect("valid language"),
                        "assets/slides/cover-en.wav".to_owned(),
                    ),
                    (
                        LanguageTag::new("fr").expect("valid language"),
                        "assets/slides/cover-fr.wav".to_owned(),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let translator = MockTranslator::default();
        let synthesizer = MockSpeechSynthesizer::default();
        let resolution = resolve_narration_with_store(
            &ProjectRepository,
            &NarrationRequest::new(temp_dir.path()),
            &translator,
            &synthesizer,
        )
        .expect("resolve narration");

        assert_eq!(resolution.translated_count, 0);
        assert_eq!(resolution.synthesized_count, 0);
        assert!(matches!(
            resolution.languages[0].segments[0].audio,
            Some(ResolvedAudio::Prerecorded { .. })
        ));
        assert!(matches!(
            resolution.languages[1].segments[0].text,
            ResolvedText::Override { .. }
        ));
        assert!(translator.calls.lock().expect("lock translator").is_empty());
        assert!(
            synthesizer
                .calls
                .lock()
                .expect("lock synthesizer")
                .is_empty()
        );
    }

    #[test]
    fn narration_resolution_translates_and_synthesizes_with_caches() {
        let (temp_dir, mut manifest) = setup_project();
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("cover.png"), "image").expect("write slide");
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("cover").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("cover-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Image,
                path: "assets/slides/cover.png".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                source_text: Some("Hello".to_owned()),
                ..rscreator_core::SlideNarration::default()
            },
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let translator = MockTranslator::default();
        let synthesizer = MockSpeechSynthesizer::default();

        let first = resolve_narration_with_store(
            &ProjectRepository,
            &NarrationRequest::new(temp_dir.path()),
            &translator,
            &synthesizer,
        )
        .expect("resolve narration");
        let second = resolve_narration_with_store(
            &ProjectRepository,
            &NarrationRequest::new(temp_dir.path()),
            &translator,
            &synthesizer,
        )
        .expect("resolve narration again");

        assert_eq!(first.translated_count, 1);
        assert_eq!(first.synthesized_count, 2);
        assert_eq!(second.translation_cache_hits, 1);
        assert_eq!(second.synthesis_cache_hits, 2);
        assert_eq!(translator.calls.lock().expect("lock translator").len(), 1);
        assert_eq!(synthesizer.calls.lock().expect("lock synthesizer").len(), 2);
        assert!(matches!(
            second.languages[1].segments[0].text,
            ResolvedText::Translated {
                cache_hit: true,
                ..
            }
        ));
        assert!(matches!(
            second.languages[0].segments[0].audio,
            Some(ResolvedAudio::Synthesized {
                cache_hit: true,
                ..
            })
        ));
    }

    #[test]
    fn narration_resolution_applies_per_language_voice_settings() {
        let (temp_dir, mut manifest) = setup_project();
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("cover.png"), "image").expect("write slide");
        manifest.openai.per_language.insert(
            LanguageTag::new("fr").expect("valid language"),
            TtsLanguageConfig {
                voice: Some("nova".to_owned()),
                speed: Some(SpeechSpeed::new(1.25).expect("valid speed")),
            },
        );
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("cover").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("cover-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Image,
                path: "assets/slides/cover.png".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                source_text: Some("Hello".to_owned()),
                ..rscreator_core::SlideNarration::default()
            },
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let translator = MockTranslator::default();
        let synthesizer = MockSpeechSynthesizer::default();
        resolve_narration_with_store(
            &ProjectRepository,
            &NarrationRequest::new(temp_dir.path()),
            &translator,
            &synthesizer,
        )
        .expect("resolve narration");

        let calls = synthesizer.calls.lock().expect("lock synthesizer");
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].voice, "alloy");
        assert_eq!(calls[0].speed, SpeechSpeed::default());
        assert_eq!(calls[1].voice, "nova");
        assert_eq!(calls[1].speed, SpeechSpeed::new(1.25).expect("valid speed"));
    }

    #[test]
    fn narration_resolution_allows_source_clip_without_generated_narration() {
        let (temp_dir, mut manifest) = setup_project();
        let clips_dir = temp_dir.path().join("assets/clips");
        fs::create_dir_all(&clips_dir).expect("create clips directory");
        fs::write(clips_dir.join("clip.mp4"), "video").expect("write clip");
        let trim = ClipTrim {
            start: MediaTimestamp::try_from("00:00:01.000".to_owned()).expect("valid timestamp"),
            end: MediaTimestamp::try_from("00:00:03.500".to_owned()).expect("valid timestamp"),
        };
        manifest.timeline = vec![TimelineItem::SourceClip(SourceClipSpec {
            id: SegmentId::new("clip-segment").expect("valid segment id"),
            path: "assets/clips/clip.mp4".to_owned(),
            trim: Some(trim),
            narration: SlideNarration::default(),
        })];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let translator = MockTranslator::default();
        let synthesizer = MockSpeechSynthesizer::default();
        let resolution = resolve_narration_with_store(
            &ProjectRepository,
            &NarrationRequest::new(temp_dir.path()),
            &translator,
            &synthesizer,
        )
        .expect("resolve narration");

        assert_eq!(resolution.translated_count, 0);
        assert_eq!(resolution.synthesized_count, 0);
        assert!(matches!(
            &resolution.languages[0].segments[0].source,
            super::ResolvedSegmentSource::SourceClip { trim: Some(source_trim), .. }
                if *source_trim == trim
        ));
        assert_eq!(resolution.languages[0].segments[0].text, ResolvedText::None);
        assert_eq!(resolution.languages[0].segments[0].audio, None);
        assert!(translator.calls.lock().expect("lock translator").is_empty());
        assert!(
            synthesizer
                .calls
                .lock()
                .expect("lock synthesizer")
                .is_empty()
        );
    }

    #[test]
    fn speech_cache_key_changes_with_speed() {
        let base = SpeechRequest {
            text: "hello".to_owned(),
            language: LanguageTag::new("en").expect("valid language"),
            model: "tts-1-hd".to_owned(),
            voice: "alloy".to_owned(),
            speed: SpeechSpeed::default(),
        };
        let faster = SpeechRequest {
            speed: SpeechSpeed::new(1.25).expect("valid speed"),
            ..base.clone()
        };

        assert_ne!(base.cache_key(), faster.cache_key());
    }

    #[test]
    fn narration_resolution_errors_when_slide_has_no_usable_narration() {
        let (temp_dir, mut manifest) = setup_project();
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("cover.png"), "image").expect("write slide");
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("cover").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("cover-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Image,
                path: "assets/slides/cover.png".to_owned(),
            },
            narration: rscreator_core::SlideNarration::default(),
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let error = resolve_narration_with_store(
            &ProjectRepository,
            &NarrationRequest::new(temp_dir.path()),
            &MockTranslator::default(),
            &MockSpeechSynthesizer::default(),
        )
        .expect_err("resolution should fail");

        assert!(
            error
                .to_string()
                .contains("no audio override or usable text")
        );
    }
}
