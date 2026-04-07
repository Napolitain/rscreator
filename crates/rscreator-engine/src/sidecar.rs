use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
};

use rscreator_core::{
    AssetId, AssetKind, AssetRef, LanguageTag, ProjectManifest, SlideId, SlideNarration, SlideSpec,
};
use serde::{Deserialize, Serialize};

use crate::{EngineError, LoadedProject, ProjectStore};

const AUDIO_EXTENSIONS: &[&str] = &["aac", "flac", "m4a", "mp3", "ogg", "opus", "wav"];

#[derive(Debug, Clone)]
pub struct SidecarSyncRequest {
    project_root: PathBuf,
}

impl SidecarSyncRequest {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            project_root: root.as_ref().to_path_buf(),
        }
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarSyncSummary {
    pub project_root: PathBuf,
    pub manifest_path: PathBuf,
    pub slides_directory: PathBuf,
    pub slide_count: usize,
    pub source_text_count: usize,
    pub text_override_count: usize,
    pub audio_override_count: usize,
}

pub(crate) fn sync_sidecars_with_store<S: ProjectStore>(
    store: &S,
    request: &SidecarSyncRequest,
) -> Result<SidecarSyncSummary, EngineError> {
    let mut project = store.load(request.project_root())?;
    let sync_result = scan_sidecars(&project)?;
    project.manifest.slides = sync_result.slides;
    store.save_manifest(&project.workspace, &project.manifest)?;

    Ok(sync_result.summary)
}

struct SidecarSyncResult {
    slides: Vec<SlideSpec>,
    summary: SidecarSyncSummary,
}

fn scan_sidecars(project: &LoadedProject) -> Result<SidecarSyncResult, EngineError> {
    let slides_dir_relative = normalize_relative_dir(&project.manifest.sidecars.slides_dir)?;
    let slides_dir_absolute = project.workspace.root().join(&slides_dir_relative);
    let index = SidecarDirectory::load(&slides_dir_absolute, &slides_dir_relative)?;

    let slides = index.build_slide_specs(&project.manifest)?;
    let summary = SidecarSyncSummary {
        project_root: project.workspace.root().to_path_buf(),
        manifest_path: project.workspace.manifest_path(),
        slides_directory: slides_dir_absolute,
        slide_count: slides.len(),
        source_text_count: slides
            .iter()
            .filter(|slide| slide.narration.source_text.is_some())
            .count(),
        text_override_count: slides
            .iter()
            .map(|slide| slide.narration.text_overrides.len())
            .sum(),
        audio_override_count: slides
            .iter()
            .map(|slide| slide.narration.audio_overrides.len())
            .sum(),
    };

    Ok(SidecarSyncResult { slides, summary })
}

#[derive(Debug, Clone)]
struct SidecarDirectory {
    absolute_dir: PathBuf,
    relative_dir: String,
    file_names: Vec<String>,
    file_set: HashSet<String>,
}

impl SidecarDirectory {
    fn load(absolute_dir: &Path, relative_dir: &str) -> Result<Self, EngineError> {
        fs::create_dir_all(absolute_dir).map_err(|source| EngineError::CreateSidecarDirectory {
            path: absolute_dir.to_path_buf(),
            source,
        })?;

        let entries =
            fs::read_dir(absolute_dir).map_err(|source| EngineError::ReadSidecarDirectory {
                path: absolute_dir.to_path_buf(),
                source,
            })?;

        let mut file_names = entries
            .map(|entry| {
                let entry = entry.map_err(|source| EngineError::ReadSidecarDirectory {
                    path: absolute_dir.to_path_buf(),
                    source,
                })?;
                let file_type =
                    entry
                        .file_type()
                        .map_err(|source| EngineError::ReadSidecarDirectory {
                            path: absolute_dir.to_path_buf(),
                            source,
                        })?;
                if !file_type.is_file() {
                    return Ok(None);
                }
                Ok(entry.file_name().to_str().map(str::to_owned))
            })
            .collect::<Result<Vec<_>, EngineError>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();

        file_names.sort_by(|left, right| compare_natural_case_insensitive(left, right));
        let file_set = file_names.iter().cloned().collect();

        Ok(Self {
            absolute_dir: absolute_dir.to_path_buf(),
            relative_dir: relative_dir.to_owned(),
            file_names,
            file_set,
        })
    }

    fn build_slide_specs(&self, manifest: &ProjectManifest) -> Result<Vec<SlideSpec>, EngineError> {
        let slide_assets = self
            .file_names
            .iter()
            .filter_map(|file_name| supported_slide_kind(file_name).map(|kind| (file_name, kind)))
            .enumerate()
            .map(|(index, (file_name, kind))| {
                self.build_slide_spec(index, file_name, kind, &manifest.input.language)
            })
            .collect::<Result<Vec<_>, EngineError>>()?;

        Ok(slide_assets)
    }

    fn build_slide_spec(
        &self,
        index: usize,
        file_name: &str,
        asset_kind: AssetKind,
        input_language: &LanguageTag,
    ) -> Result<SlideSpec, EngineError> {
        let stem = file_stem(file_name);
        let id_suffix = slugify_component(stem);
        let candidate_bases = slide_narration_base_candidates(stem);
        let source_text = self.resolve_source_text(&candidate_bases, input_language)?;
        let input_audio = self.resolve_input_audio(&candidate_bases, input_language)?;
        let text_overrides = self.resolve_text_overrides(&candidate_bases, input_language)?;
        let mut audio_overrides = self.resolve_audio_overrides(&candidate_bases, input_language)?;

        if let Some(audio_path) = input_audio {
            audio_overrides.insert(input_language.clone(), audio_path);
        }

        if source_text.is_none() && !audio_overrides.contains_key(input_language) {
            return Err(EngineError::InvalidSidecar(format!(
                "slide `{file_name}` has no source narration sidecar for `{input_language}`"
            )));
        }

        Ok(SlideSpec {
            id: SlideId::new(format!("slide_{index:04}_{id_suffix}"))?,
            asset: AssetRef {
                id: AssetId::new(format!("asset_{index:04}_{id_suffix}"))?,
                kind: asset_kind,
                path: self.relative_file_path(file_name),
            },
            narration: SlideNarration {
                source_text,
                text_overrides,
                audio_overrides,
            },
        })
    }

    fn resolve_source_text(
        &self,
        candidate_bases: &[String],
        input_language: &LanguageTag,
    ) -> Result<Option<String>, EngineError> {
        if let Some(file_name) =
            self.select_single_text_match(candidate_bases, Some(input_language))?
        {
            return self.read_text_file(&file_name).map(Some);
        }

        if let Some(file_name) = self.select_single_text_match(candidate_bases, None)? {
            return self.read_text_file(&file_name).map(Some);
        }

        Ok(None)
    }

    fn resolve_text_overrides(
        &self,
        candidate_bases: &[String],
        input_language: &LanguageTag,
    ) -> Result<BTreeMap<LanguageTag, String>, EngineError> {
        let mut text_overrides = BTreeMap::new();
        for language in self.discover_text_languages(candidate_bases)? {
            if &language == input_language {
                continue;
            }

            if let Some(file_name) =
                self.select_single_text_match(candidate_bases, Some(&language))?
            {
                text_overrides.insert(language, self.read_text_file(&file_name)?);
            }
        }

        Ok(text_overrides)
    }

    fn resolve_input_audio(
        &self,
        candidate_bases: &[String],
        input_language: &LanguageTag,
    ) -> Result<Option<String>, EngineError> {
        if let Some(file_name) =
            self.select_single_audio_match(candidate_bases, Some(input_language))?
        {
            return Ok(Some(self.relative_file_path(&file_name)));
        }

        if let Some(file_name) = self.select_single_audio_match(candidate_bases, None)? {
            return Ok(Some(self.relative_file_path(&file_name)));
        }

        Ok(None)
    }

    fn resolve_audio_overrides(
        &self,
        candidate_bases: &[String],
        input_language: &LanguageTag,
    ) -> Result<BTreeMap<LanguageTag, String>, EngineError> {
        let mut audio_overrides = BTreeMap::new();
        for language in self.discover_audio_languages(candidate_bases)? {
            if &language == input_language {
                continue;
            }

            if let Some(file_name) =
                self.select_single_audio_match(candidate_bases, Some(&language))?
            {
                audio_overrides.insert(language, self.relative_file_path(&file_name));
            }
        }

        Ok(audio_overrides)
    }

    fn discover_text_languages(
        &self,
        candidate_bases: &[String],
    ) -> Result<BTreeSet<LanguageTag>, EngineError> {
        let mut languages = BTreeSet::new();
        for file_name in &self.file_names {
            if !file_name.ends_with(".txt") {
                continue;
            }

            for base in candidate_bases {
                let prefix = format!("{base}.");
                let Some(rest) = file_name.strip_prefix(&prefix) else {
                    continue;
                };
                let Some(language) = rest.strip_suffix(".txt") else {
                    continue;
                };
                if language.is_empty() || language.contains('.') {
                    continue;
                }
                if let Ok(language) = LanguageTag::new(language) {
                    languages.insert(language);
                }
            }
        }
        Ok(languages)
    }

    fn discover_audio_languages(
        &self,
        candidate_bases: &[String],
    ) -> Result<BTreeSet<LanguageTag>, EngineError> {
        let mut languages = BTreeSet::new();
        for file_name in &self.file_names {
            for base in candidate_bases {
                let prefix = format!("{base}.");
                let Some(rest) = file_name.strip_prefix(&prefix) else {
                    continue;
                };

                for extension in AUDIO_EXTENSIONS {
                    let suffix = format!(".{extension}");
                    let Some(language) = rest.strip_suffix(&suffix) else {
                        continue;
                    };
                    if language.is_empty() || language.contains('.') {
                        continue;
                    }
                    if let Ok(language) = LanguageTag::new(language) {
                        languages.insert(language);
                    }
                }
            }
        }
        Ok(languages)
    }

    fn select_single_text_match(
        &self,
        candidate_bases: &[String],
        language: Option<&LanguageTag>,
    ) -> Result<Option<String>, EngineError> {
        let candidates = candidate_bases
            .iter()
            .map(|base| match language {
                Some(language) => format!("{base}.{}.txt", language.as_str()),
                None => format!("{base}.txt"),
            })
            .filter(|candidate| self.file_set.contains(candidate))
            .collect::<Vec<_>>();

        self.select_single_match("text sidecars", candidates)
    }

    fn select_single_audio_match(
        &self,
        candidate_bases: &[String],
        language: Option<&LanguageTag>,
    ) -> Result<Option<String>, EngineError> {
        let candidates = candidate_bases
            .iter()
            .flat_map(|base| {
                AUDIO_EXTENSIONS
                    .iter()
                    .map(move |extension| match language {
                        Some(language) => format!("{base}.{}.{}", language.as_str(), extension),
                        None => format!("{base}.{extension}"),
                    })
            })
            .filter(|candidate| self.file_set.contains(candidate))
            .collect::<Vec<_>>();

        self.select_single_match("audio sidecars", candidates)
    }

    fn select_single_match(
        &self,
        kind: &str,
        matches: Vec<String>,
    ) -> Result<Option<String>, EngineError> {
        if matches.len() > 1 {
            return Err(EngineError::InvalidSidecar(format!(
                "multiple matching {kind} found: {}",
                matches.join(", ")
            )));
        }

        Ok(matches.into_iter().next())
    }

    fn read_text_file(&self, file_name: &str) -> Result<String, EngineError> {
        let path = self.absolute_dir.join(file_name);
        let data = fs::read_to_string(&path)
            .map_err(|source| EngineError::ReadSidecarText { path, source })?;
        let text = data.trim().to_owned();
        if text.is_empty() {
            return Err(EngineError::InvalidSidecar(format!(
                "text sidecar `{file_name}` is empty"
            )));
        }
        Ok(text)
    }

    fn relative_file_path(&self, file_name: &str) -> String {
        join_manifest_path(&self.relative_dir, file_name)
    }
}

fn normalize_relative_dir(value: &str) -> Result<String, EngineError> {
    let trimmed = value.trim_matches('/');
    if trimmed.is_empty() {
        return Err(EngineError::InvalidSidecar(
            "sidecar slides directory must not be empty".to_owned(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn join_manifest_path(directory: &str, file_name: &str) -> String {
    format!("{}/{}", directory.trim_end_matches('/'), file_name)
}

fn file_stem(file_name: &str) -> &str {
    file_name
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(file_name)
}

fn supported_slide_kind(file_name: &str) -> Option<AssetKind> {
    let extension = file_name.rsplit_once('.').map(|(_, extension)| extension)?;
    match extension.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" => Some(AssetKind::Image),
        "mp4" | "mov" | "avi" | "mkv" | "webm" => Some(AssetKind::Video),
        "pdf" => Some(AssetKind::Pdf),
        _ => None,
    }
}

fn slugify_component(value: &str) -> String {
    let mut slug = String::new();
    let mut last_was_separator = false;

    for character in value.chars() {
        let next = if character.is_ascii_alphanumeric() {
            Some(character.to_ascii_lowercase())
        } else if character == '-' || character == '_' {
            Some(character)
        } else {
            None
        };

        match next {
            Some(character) => {
                slug.push(character);
                last_was_separator = false;
            }
            None if !last_was_separator && !slug.is_empty() => {
                slug.push('-');
                last_was_separator = true;
            }
            None => {}
        }
    }

    slug.trim_matches(&['-', '_'][..]).to_owned()
}

fn slide_narration_base_candidates(stem: &str) -> Vec<String> {
    let mut candidates = vec![stem.to_owned()];
    if let Some((prefix, page_suffix)) = stem.rsplit_once("-page-")
        && !page_suffix.is_empty()
        && page_suffix
            .chars()
            .all(|character| character.is_ascii_digit())
        && let Ok(page_number) = page_suffix.parse::<usize>()
    {
        candidates.push(format!("{prefix}-p{page_number:03}"));
        candidates.push(format!("{prefix}-p{page_number}"));
    }
    candidates
}

fn compare_natural_case_insensitive(left: &str, right: &str) -> Ordering {
    let left_bytes = left.as_bytes();
    let right_bytes = right.as_bytes();
    let mut left_index = 0;
    let mut right_index = 0;

    while left_index < left_bytes.len() && right_index < right_bytes.len() {
        let left_is_digit = left_bytes[left_index].is_ascii_digit();
        let right_is_digit = right_bytes[right_index].is_ascii_digit();

        if left_is_digit && right_is_digit {
            let left_start = left_index;
            let right_start = right_index;

            while left_index < left_bytes.len() && left_bytes[left_index].is_ascii_digit() {
                left_index += 1;
            }
            while right_index < right_bytes.len() && right_bytes[right_index].is_ascii_digit() {
                right_index += 1;
            }

            let left_number = &left[left_start..left_index];
            let right_number = &right[right_start..right_index];
            let order = compare_numeric_tokens(left_number, right_number);
            if order != Ordering::Equal {
                return order;
            }
            continue;
        }

        let left_start = left_index;
        let right_start = right_index;

        while left_index < left_bytes.len() && !left_bytes[left_index].is_ascii_digit() {
            left_index += 1;
        }
        while right_index < right_bytes.len() && !right_bytes[right_index].is_ascii_digit() {
            right_index += 1;
        }

        let left_chunk = left[left_start..left_index].to_ascii_lowercase();
        let right_chunk = right[right_start..right_index].to_ascii_lowercase();
        let order = left_chunk.cmp(&right_chunk);
        if order != Ordering::Equal {
            return order;
        }
    }

    left_bytes.len().cmp(&right_bytes.len())
}

fn compare_numeric_tokens(left: &str, right: &str) -> Ordering {
    let left_trimmed = left.trim_start_matches('0');
    let right_trimmed = right.trim_start_matches('0');
    let left_normalized = if left_trimmed.is_empty() {
        "0"
    } else {
        left_trimmed
    };
    let right_normalized = if right_trimmed.is_empty() {
        "0"
    } else {
        right_trimmed
    };

    left_normalized
        .len()
        .cmp(&right_normalized.len())
        .then_with(|| left_normalized.cmp(right_normalized))
        .then_with(|| left.len().cmp(&right.len()))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use rscreator_core::LanguageTag;

    use crate::{ProjectRepository, sidecar::sync_sidecars_with_store};

    use super::{
        SidecarSyncRequest, compare_natural_case_insensitive, slide_narration_base_candidates,
    };

    #[test]
    fn natural_sort_matches_expected_slide_order() {
        let mut names = vec![
            "slide10.png".to_owned(),
            "slide2.png".to_owned(),
            "Slide1.png".to_owned(),
        ];

        names.sort_by(|left, right| compare_natural_case_insensitive(left, right));

        assert_eq!(names, vec!["Slide1.png", "slide2.png", "slide10.png"]);
    }

    #[test]
    fn pdf_page_aliases_include_short_and_padded_forms() {
        assert_eq!(
            slide_narration_base_candidates("02-handout-page-0007"),
            vec![
                "02-handout-page-0007".to_owned(),
                "02-handout-p007".to_owned(),
                "02-handout-p7".to_owned()
            ]
        );
    }

    #[test]
    fn sync_sidecars_imports_natural_order_and_overrides() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");

        fs::write(slides_dir.join("slide10.png"), "image").expect("write slide");
        fs::write(slides_dir.join("slide10.txt"), "Narration").expect("write text");
        fs::write(slides_dir.join("slide2.png"), "image").expect("write slide");
        fs::write(slides_dir.join("slide2.fr.txt"), "Bonjour").expect("write fr text");
        fs::write(slides_dir.join("slide2.txt"), "Hello").expect("write source text");
        fs::write(slides_dir.join("slide2.en.wav"), "audio").expect("write audio");

        let summary = sync_sidecars_with_store(
            &ProjectRepository,
            &SidecarSyncRequest::new(temp_dir.path()),
        )
        .expect("sync should succeed");
        let synced_project = ProjectRepository::load(temp_dir.path()).expect("reload project");

        assert_eq!(summary.slide_count, 2);
        assert_eq!(
            synced_project
                .manifest
                .slides
                .iter()
                .map(|slide| slide.asset.path.clone())
                .collect::<Vec<_>>(),
            vec![
                "assets/slides/slide2.png".to_owned(),
                "assets/slides/slide10.png".to_owned(),
            ]
        );
        assert_eq!(
            synced_project.manifest.slides[0]
                .narration
                .source_text
                .as_deref(),
            Some("Hello")
        );
        assert_eq!(
            synced_project.manifest.slides[0]
                .narration
                .text_overrides
                .get(&LanguageTag::new("fr").expect("valid language"))
                .map(String::as_str),
            Some("Bonjour")
        );
        assert_eq!(
            synced_project.manifest.slides[0]
                .narration
                .audio_overrides
                .get(&LanguageTag::new("en").expect("valid language"))
                .map(String::as_str),
            Some("assets/slides/slide2.en.wav")
        );
    }

    #[test]
    fn sync_sidecars_errors_when_source_narration_is_missing() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");

        fs::write(slides_dir.join("slide1.png"), "image").expect("write slide");

        let error = sync_sidecars_with_store(
            &ProjectRepository,
            &SidecarSyncRequest::new(temp_dir.path()),
        )
        .expect_err("sync should fail");

        assert!(error.to_string().contains("no source narration sidecar"));
    }

    #[test]
    fn sync_sidecars_errors_on_ambiguous_audio_matches() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");

        fs::write(slides_dir.join("slide1.png"), "image").expect("write slide");
        fs::write(slides_dir.join("slide1.txt"), "Hello").expect("write text");
        fs::write(slides_dir.join("slide1.en.mp3"), "audio").expect("write audio");
        fs::write(slides_dir.join("slide1.en.wav"), "audio").expect("write audio");

        let error = sync_sidecars_with_store(
            &ProjectRepository,
            &SidecarSyncRequest::new(temp_dir.path()),
        )
        .expect_err("sync should fail");

        assert!(
            error
                .to_string()
                .contains("multiple matching audio sidecars")
        );
    }

    #[test]
    fn sync_sidecars_supports_pdf_page_alias_sidecars() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");

        fs::write(slides_dir.join("02-handout-page-0007.png"), "image").expect("write slide");
        fs::write(slides_dir.join("02-handout-p007.txt"), "Page narration").expect("write text");

        sync_sidecars_with_store(
            &ProjectRepository,
            &SidecarSyncRequest::new(temp_dir.path()),
        )
        .expect("sync should succeed");
        let project = ProjectRepository::load(temp_dir.path()).expect("reload project");

        assert_eq!(
            project.manifest.slides[0].narration.source_text.as_deref(),
            Some("Page narration")
        );
    }
}
