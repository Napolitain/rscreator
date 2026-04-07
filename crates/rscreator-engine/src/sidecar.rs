use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use blake3::Hasher;
use rscreator_core::{
    AssetId, AssetKind, AssetRef, LanguageTag, SlideId, SlideNarration, SlideSpec,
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
    sync_sidecars_with_store_and_expander(store, request, &SystemPdfPageExpander)
}

fn sync_sidecars_with_store_and_expander<S: ProjectStore, E: PdfPageExpander>(
    store: &S,
    request: &SidecarSyncRequest,
    pdf_page_expander: &E,
) -> Result<SidecarSyncSummary, EngineError> {
    let mut project = store.load(request.project_root())?;
    let sync_result = scan_sidecars(&project, pdf_page_expander)?;
    project.manifest.slides = sync_result.slides;
    store.save_manifest(&project.workspace, &project.manifest)?;

    Ok(sync_result.summary)
}

struct SidecarSyncResult {
    slides: Vec<SlideSpec>,
    summary: SidecarSyncSummary,
}

#[derive(Debug, Clone)]
struct SlideAssetEntry {
    label: String,
    asset_kind: AssetKind,
    asset_path: String,
    narration_stem: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PdfExpandedPage {
    file_name: String,
    manifest_path: String,
}

trait PdfPageExpander {
    fn expand(
        &self,
        source_absolute_path: &Path,
        output_root_absolute: &Path,
        output_root_relative: &str,
    ) -> Result<Vec<PdfExpandedPage>, EngineError>;
}

#[derive(Debug, Default, Clone, Copy)]
struct SystemPdfPageExpander;

fn scan_sidecars<E: PdfPageExpander>(
    project: &LoadedProject,
    pdf_page_expander: &E,
) -> Result<SidecarSyncResult, EngineError> {
    let slides_dir_relative = normalize_relative_dir(&project.manifest.sidecars.slides_dir)?;
    let slides_dir_absolute = project.workspace.root().join(&slides_dir_relative);
    let index = SidecarDirectory::load(&slides_dir_absolute, &slides_dir_relative)?;

    let slides = index.build_slide_specs(project, pdf_page_expander)?;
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

    fn build_slide_specs<E: PdfPageExpander>(
        &self,
        project: &LoadedProject,
        pdf_page_expander: &E,
    ) -> Result<Vec<SlideSpec>, EngineError> {
        let slide_assets = self.build_slide_assets(pdf_page_expander)?;

        slide_assets
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                self.build_slide_spec(index, entry, &project.manifest.input.language)
            })
            .collect::<Result<Vec<_>, EngineError>>()
    }

    fn build_slide_assets<E: PdfPageExpander>(
        &self,
        pdf_page_expander: &E,
    ) -> Result<Vec<SlideAssetEntry>, EngineError> {
        let pdf_output_root_absolute = self.absolute_dir.join(".pdf");
        let pdf_output_root_relative = join_manifest_path(&self.relative_dir, ".pdf");
        let mut slide_assets = Vec::new();

        for file_name in &self.file_names {
            let Some(kind) = supported_slide_kind(file_name) else {
                continue;
            };

            if kind == AssetKind::Pdf {
                let expanded_pages = pdf_page_expander.expand(
                    &self.absolute_dir.join(file_name),
                    &pdf_output_root_absolute,
                    &pdf_output_root_relative,
                )?;
                for expanded_page in expanded_pages {
                    slide_assets.push(SlideAssetEntry {
                        label: expanded_page.file_name.clone(),
                        asset_kind: AssetKind::Image,
                        narration_stem: file_stem(&expanded_page.file_name).to_owned(),
                        asset_path: expanded_page.manifest_path,
                    });
                }
                continue;
            }

            slide_assets.push(SlideAssetEntry {
                label: file_name.clone(),
                asset_kind: kind,
                narration_stem: file_stem(file_name).to_owned(),
                asset_path: self.relative_file_path(file_name),
            });
        }

        Ok(slide_assets)
    }

    fn build_slide_spec(
        &self,
        index: usize,
        asset: &SlideAssetEntry,
        input_language: &LanguageTag,
    ) -> Result<SlideSpec, EngineError> {
        let id_suffix = slugify_component(&asset.narration_stem);
        let candidate_bases = slide_narration_base_candidates(&asset.narration_stem);
        let source_text = self.resolve_source_text(&candidate_bases, input_language)?;
        let input_audio = self.resolve_input_audio(&candidate_bases, input_language)?;
        let text_overrides = self.resolve_text_overrides(&candidate_bases, input_language)?;
        let mut audio_overrides = self.resolve_audio_overrides(&candidate_bases, input_language)?;

        if let Some(audio_path) = input_audio {
            audio_overrides.insert(input_language.clone(), audio_path);
        }

        if source_text.is_none() && !audio_overrides.contains_key(input_language) {
            return Err(EngineError::InvalidSidecar(format!(
                "slide `{}` has no source narration sidecar for `{input_language}`",
                asset.label
            )));
        }

        Ok(SlideSpec {
            id: SlideId::new(format!("slide_{index:04}_{id_suffix}"))?,
            asset: AssetRef {
                id: AssetId::new(format!("asset_{index:04}_{id_suffix}"))?,
                kind: asset.asset_kind,
                path: asset.asset_path.clone(),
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

impl PdfPageExpander for SystemPdfPageExpander {
    fn expand(
        &self,
        source_absolute_path: &Path,
        output_root_absolute: &Path,
        output_root_relative: &str,
    ) -> Result<Vec<PdfExpandedPage>, EngineError> {
        let source_hash = hash_file(source_absolute_path)?;
        let base_name = sanitize_pdf_artifact_name(file_stem(
            source_absolute_path
                .file_name()
                .and_then(|file_name| file_name.to_str())
                .ok_or_else(|| {
                    EngineError::InvalidSidecar(format!(
                        "PDF path `{}` has no valid file name",
                        source_absolute_path.display()
                    ))
                })?,
        ));
        let artifact_dir_name = format!("{}-{}", base_name, &source_hash[..12]);
        let artifact_dir_absolute = output_root_absolute.join(&artifact_dir_name);
        let artifact_dir_relative = join_manifest_path(output_root_relative, &artifact_dir_name);

        if let Some(cached_pages) = load_cached_pdf_pages(
            &artifact_dir_absolute,
            &artifact_dir_relative,
            &base_name,
            &source_hash,
        )? {
            return Ok(cached_pages);
        }

        match fs::remove_dir_all(&artifact_dir_absolute) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(EngineError::CreateDirectory {
                    path: artifact_dir_absolute.clone(),
                    source,
                });
            }
        }
        fs::create_dir_all(&artifact_dir_absolute).map_err(|source| {
            EngineError::CreateDirectory {
                path: artifact_dir_absolute.clone(),
                source,
            }
        })?;

        let page_count = get_pdf_page_count(source_absolute_path)?;
        if page_count < 1 {
            return Err(EngineError::InvalidSidecar(format!(
                "PDF `{}` does not contain any pages",
                source_absolute_path.display()
            )));
        }

        let split_template_absolute =
            artifact_dir_absolute.join(format!("{base_name}-page-%04d.pdf"));
        run_pdf_command(
            "pdfseparate",
            source_absolute_path,
            &[
                source_absolute_path.display().to_string(),
                split_template_absolute.display().to_string(),
            ],
        )?;

        let mut rendered_pages = Vec::with_capacity(page_count);
        for page in 1..=page_count {
            let split_pdf_absolute =
                artifact_dir_absolute.join(format!("{base_name}-page-{page:04}.pdf"));
            let render_base_absolute =
                artifact_dir_absolute.join(format!("{base_name}-page-{page:04}"));
            run_pdf_command(
                "pdftocairo",
                source_absolute_path,
                &[
                    "-png".to_owned(),
                    "-singlefile".to_owned(),
                    split_pdf_absolute.display().to_string(),
                    render_base_absolute.display().to_string(),
                ],
            )?;

            let rendered_page_absolute = render_base_absolute.with_extension("png");
            if !rendered_page_absolute.exists() {
                return Err(EngineError::InvalidSidecar(format!(
                    "rendered PDF page missing for `{}`: {}",
                    source_absolute_path.display(),
                    rendered_page_absolute.display()
                )));
            }

            rendered_pages.push(PdfExpandedPage {
                file_name: format!("{base_name}-page-{page:04}.png"),
                manifest_path: join_manifest_path(
                    &artifact_dir_relative,
                    &format!("{base_name}-page-{page:04}.png"),
                ),
            });
        }

        save_pdf_cache_manifest(&artifact_dir_absolute, &source_hash, page_count)?;
        Ok(rendered_pages)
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PdfCacheManifest {
    source_hash: String,
    page_count: usize,
}

fn load_cached_pdf_pages(
    artifact_dir_absolute: &Path,
    artifact_dir_relative: &str,
    base_name: &str,
    source_hash: &str,
) -> Result<Option<Vec<PdfExpandedPage>>, EngineError> {
    let manifest_path = artifact_dir_absolute.join("manifest.json");
    let manifest_source = match fs::read_to_string(&manifest_path) {
        Ok(source) => source,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(EngineError::ReadCacheFile {
                path: manifest_path,
                source,
            });
        }
    };

    let manifest: PdfCacheManifest = match serde_json::from_str(&manifest_source) {
        Ok(manifest) => manifest,
        Err(_) => return Ok(None),
    };
    if manifest.source_hash != source_hash || manifest.page_count == 0 {
        return Ok(None);
    }

    let mut pages = Vec::with_capacity(manifest.page_count);
    for page in 1..=manifest.page_count {
        let file_name = format!("{base_name}-page-{page:04}.png");
        let rendered_page_absolute = artifact_dir_absolute.join(&file_name);
        if !rendered_page_absolute.exists() {
            return Ok(None);
        }
        pages.push(PdfExpandedPage {
            file_name: file_name.clone(),
            manifest_path: join_manifest_path(artifact_dir_relative, &file_name),
        });
    }

    Ok(Some(pages))
}

fn save_pdf_cache_manifest(
    artifact_dir_absolute: &Path,
    source_hash: &str,
    page_count: usize,
) -> Result<(), EngineError> {
    let manifest_path = artifact_dir_absolute.join("manifest.json");
    let manifest = PdfCacheManifest {
        source_hash: source_hash.to_owned(),
        page_count,
    };
    let data = serde_json::to_string(&manifest).map_err(|error| {
        EngineError::InvalidSidecar(format!(
            "failed to serialize PDF cache manifest `{}`: {error}",
            manifest_path.display()
        ))
    })?;
    fs::write(&manifest_path, data).map_err(|source| EngineError::WriteCacheFile {
        path: manifest_path,
        source,
    })
}

fn get_pdf_page_count(source_absolute_path: &Path) -> Result<usize, EngineError> {
    let output = run_pdf_command(
        "pdfinfo",
        source_absolute_path,
        &[source_absolute_path.display().to_string()],
    )?;
    let (page_count, encrypted) = parse_pdf_info_output(&output)?;
    if encrypted {
        return Err(EngineError::InvalidSidecar(format!(
            "encrypted PDFs are not supported: {}",
            source_absolute_path.display()
        )));
    }
    Ok(page_count)
}

fn parse_pdf_info_output(output: &[u8]) -> Result<(usize, bool), EngineError> {
    let mut page_count = None;
    let mut encrypted = false;

    for line in String::from_utf8_lossy(output).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(value) = line.strip_prefix("Pages:") {
            let value = value.trim();
            let parsed_page_count = value.parse::<usize>().map_err(|_| {
                EngineError::InvalidSidecar(format!("invalid PDF page count `{value}`"))
            })?;
            page_count = Some(parsed_page_count);
            continue;
        }

        if let Some(value) = line.strip_prefix("Encrypted:") {
            encrypted = !value.trim().to_ascii_lowercase().starts_with("no");
        }
    }

    match page_count {
        Some(page_count) => Ok((page_count, encrypted)),
        None => Err(EngineError::InvalidSidecar(
            "PDF page count not found in pdfinfo output".to_owned(),
        )),
    }
}

fn run_pdf_command(
    program: &str,
    source_absolute_path: &Path,
    args: &[String],
) -> Result<Vec<u8>, EngineError> {
    let output = Command::new(program).args(args).output().map_err(|error| {
        EngineError::InvalidSidecar(format_pdf_command_error(
            program,
            source_absolute_path,
            Some(&error),
            &[],
        ))
    })?;
    if output.status.success() {
        return Ok(output.stdout);
    }

    let output_text = if !output.stderr.is_empty() {
        output.stderr
    } else {
        output.stdout
    };
    Err(EngineError::InvalidSidecar(format_pdf_command_error(
        program,
        source_absolute_path,
        None,
        &output_text,
    )))
}

fn format_pdf_command_error(
    program: &str,
    source_absolute_path: &Path,
    io_error: Option<&io::Error>,
    output: &[u8],
) -> String {
    if let Some(error) = io_error
        && error.kind() == io::ErrorKind::NotFound
    {
        return format!(
            "PDF input requires {program} in PATH to process {}",
            source_absolute_path.display()
        );
    }

    let output_text = String::from_utf8_lossy(output).trim().to_owned();
    let lower_output = output_text.to_ascii_lowercase();
    if lower_output.contains("encrypted") || lower_output.contains("password") {
        return format!(
            "encrypted PDFs are not supported: {}",
            source_absolute_path.display()
        );
    }
    if output_text.is_empty() {
        return format!("{program} failed for {}", source_absolute_path.display());
    }
    format!(
        "{program} failed for {}: {output_text}",
        source_absolute_path.display()
    )
}

fn hash_file(path: &Path) -> Result<String, EngineError> {
    let content = fs::read(path).map_err(|source| EngineError::ReadCacheFile {
        path: path.to_path_buf(),
        source,
    })?;
    let mut hasher = Hasher::new();
    hasher.update(&content);
    Ok(hasher.finalize().to_hex().to_string())
}

fn sanitize_pdf_artifact_name(name: &str) -> String {
    let mut sanitized = String::new();
    let mut last_was_separator = false;

    for character in name.chars() {
        if character.is_ascii_alphanumeric()
            || character == '.'
            || character == '_'
            || character == '-'
        {
            sanitized.push(character);
            last_was_separator = false;
            continue;
        }

        if !last_was_separator {
            sanitized.push('-');
            last_was_separator = true;
        }
    }

    let sanitized = sanitized.trim_matches(&['-', '.'][..]).to_owned();
    if sanitized.is_empty() {
        "slide".to_owned()
    } else {
        sanitized
    }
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
    use std::{collections::BTreeMap, fs, sync::Mutex};

    use tempfile::tempdir;

    use rscreator_core::LanguageTag;

    use crate::{EngineError, ProjectRepository, sidecar::sync_sidecars_with_store};

    use super::{
        PdfExpandedPage, PdfPageExpander, SidecarSyncRequest, compare_natural_case_insensitive,
        parse_pdf_info_output, sanitize_pdf_artifact_name, slide_narration_base_candidates,
        sync_sidecars_with_store_and_expander,
    };

    #[derive(Default)]
    struct MockPdfPageExpander {
        calls: Mutex<Vec<String>>,
        results: BTreeMap<String, Vec<PdfExpandedPage>>,
    }

    impl PdfPageExpander for MockPdfPageExpander {
        fn expand(
            &self,
            source_absolute_path: &std::path::Path,
            _output_root_absolute: &std::path::Path,
            _output_root_relative: &str,
        ) -> Result<Vec<PdfExpandedPage>, EngineError> {
            let file_name = source_absolute_path
                .file_name()
                .and_then(|value| value.to_str())
                .expect("valid file name")
                .to_owned();
            self.calls
                .lock()
                .expect("lock calls")
                .push(file_name.clone());
            self.results.get(&file_name).cloned().ok_or_else(|| {
                EngineError::InvalidSidecar(format!(
                    "unexpected PDF expansion request: {file_name}"
                ))
            })
        }
    }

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
    fn parse_pdf_info_output_reads_page_count_and_encryption() {
        let (page_count, encrypted) =
            parse_pdf_info_output(b"Title: demo\nPages: 12\nEncrypted: no\n")
                .expect("parse pdfinfo");
        assert_eq!(page_count, 12);
        assert!(!encrypted);
    }

    #[test]
    fn sanitize_pdf_artifact_name_matches_expected_shape() {
        assert_eq!(
            sanitize_pdf_artifact_name("Quarterly Review (final)"),
            "Quarterly-Review-final"
        );
        assert_eq!(sanitize_pdf_artifact_name("..."), "slide");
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

    #[test]
    fn sync_sidecars_expands_raw_pdfs_into_page_slides() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");

        fs::write(slides_dir.join("01-intro.png"), "image").expect("write slide");
        fs::write(slides_dir.join("01-intro.txt"), "Intro").expect("write text");
        fs::write(slides_dir.join("02-handout.pdf"), "pdf").expect("write pdf");
        fs::write(slides_dir.join("02-handout-p001.txt"), "Page one").expect("write page 1 text");
        fs::write(slides_dir.join("02-handout-page-0002.txt"), "Page two")
            .expect("write page 2 text");

        let pdf_expander = MockPdfPageExpander {
            results: [(
                "02-handout.pdf".to_owned(),
                vec![
                    PdfExpandedPage {
                        file_name: "02-handout-page-0001.png".to_owned(),
                        manifest_path:
                            "assets/slides/.pdf/02-handout-hash123/02-handout-page-0001.png"
                                .to_owned(),
                    },
                    PdfExpandedPage {
                        file_name: "02-handout-page-0002.png".to_owned(),
                        manifest_path:
                            "assets/slides/.pdf/02-handout-hash123/02-handout-page-0002.png"
                                .to_owned(),
                    },
                ],
            )]
            .into_iter()
            .collect(),
            ..MockPdfPageExpander::default()
        };

        let summary = sync_sidecars_with_store_and_expander(
            &ProjectRepository,
            &SidecarSyncRequest::new(temp_dir.path()),
            &pdf_expander,
        )
        .expect("sync should succeed");
        let project = ProjectRepository::load(temp_dir.path()).expect("reload project");

        assert_eq!(summary.slide_count, 3);
        assert_eq!(
            pdf_expander.calls.lock().expect("lock calls").as_slice(),
            &["02-handout.pdf".to_owned()]
        );
        assert_eq!(
            project
                .manifest
                .slides
                .iter()
                .map(|slide| slide.asset.path.clone())
                .collect::<Vec<_>>(),
            vec![
                "assets/slides/01-intro.png".to_owned(),
                "assets/slides/.pdf/02-handout-hash123/02-handout-page-0001.png".to_owned(),
                "assets/slides/.pdf/02-handout-hash123/02-handout-page-0002.png".to_owned(),
            ]
        );
        assert_eq!(
            project.manifest.slides[1].narration.source_text.as_deref(),
            Some("Page one")
        );
        assert_eq!(
            project.manifest.slides[2].narration.source_text.as_deref(),
            Some("Page two")
        );
    }
}
