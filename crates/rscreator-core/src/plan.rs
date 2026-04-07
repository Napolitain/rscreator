use std::path::PathBuf;

use blake3::Hasher;
use serde::{Deserialize, Serialize};

use crate::{AssetRef, LanguageTag, OutputFormat, ProjectManifest, SlideId, WorkspacePaths};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenderPlan {
    pub project_name: String,
    pub project_root: PathBuf,
    pub manifest_path: PathBuf,
    pub input_language: LanguageTag,
    pub output_languages: Vec<LanguageTag>,
    pub slide_count: usize,
    pub output_directory: PathBuf,
    pub primary_format: OutputFormat,
    pub cache_layout: CacheLayout,
    pub cache_key_seed: String,
    pub stages: Vec<PlanStage>,
    pub slides: Vec<PlannedSlide>,
}

impl RenderPlan {
    pub fn build(workspace: &WorkspacePaths, manifest: &ProjectManifest) -> Self {
        let output_languages = manifest.output.languages.clone();
        let stages = build_stages(manifest, &output_languages);
        let slides = manifest
            .slides
            .iter()
            .map(PlannedSlide::from)
            .collect::<Vec<_>>();

        Self {
            project_name: manifest.project.name.clone(),
            project_root: workspace.root().to_path_buf(),
            manifest_path: workspace.manifest_path(),
            input_language: manifest.input.language.clone(),
            output_languages,
            slide_count: manifest.slides.len(),
            output_directory: workspace.root().join(&manifest.output.directory),
            primary_format: manifest.output.primary_format,
            cache_layout: CacheLayout::from_workspace(workspace),
            cache_key_seed: build_cache_key_seed(manifest),
            stages,
            slides,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheLayout {
    pub translations: PathBuf,
    pub tts: PathBuf,
    pub segments: PathBuf,
    pub renders: PathBuf,
}

impl CacheLayout {
    pub fn from_workspace(workspace: &WorkspacePaths) -> Self {
        Self {
            translations: workspace.translation_cache_dir(),
            tts: workspace.tts_cache_dir(),
            segments: workspace.segment_cache_dir(),
            renders: workspace.render_cache_dir(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlannedSlide {
    pub id: SlideId,
    pub asset: AssetRef,
    pub source_text_present: bool,
    pub text_override_languages: Vec<LanguageTag>,
    pub audio_override_languages: Vec<LanguageTag>,
}

impl From<&crate::SlideSpec> for PlannedSlide {
    fn from(value: &crate::SlideSpec) -> Self {
        Self {
            id: value.id.clone(),
            asset: value.asset.clone(),
            source_text_present: value.narration.source_text.is_some(),
            text_override_languages: value.narration.text_overrides.keys().cloned().collect(),
            audio_override_languages: value.narration.audio_overrides.keys().cloned().collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PlanStage {
    ResolveCache,
    ResolveTranslations,
    ResolveNarration,
    RenderSegments,
    AssembleOutputs,
}

fn build_stages(manifest: &ProjectManifest, output_languages: &[LanguageTag]) -> Vec<PlanStage> {
    let mut stages = vec![PlanStage::ResolveCache];

    if output_languages
        .iter()
        .any(|language| language != &manifest.input.language)
    {
        stages.push(PlanStage::ResolveTranslations);
    }

    if manifest.slides.iter().any(|slide| {
        slide.narration.source_text.is_some()
            || !slide.narration.text_overrides.is_empty()
            || !slide.narration.audio_overrides.is_empty()
    }) {
        stages.push(PlanStage::ResolveNarration);
    }

    stages.push(PlanStage::RenderSegments);
    stages.push(PlanStage::AssembleOutputs);
    stages
}

fn build_cache_key_seed(manifest: &ProjectManifest) -> String {
    let mut hasher = Hasher::new();
    hasher.update(manifest.project.name.as_bytes());
    hasher.update(manifest.input.language.as_str().as_bytes());
    hasher.update(manifest.output.directory.as_bytes());

    for language in &manifest.output.languages {
        hasher.update(language.as_str().as_bytes());
    }

    for slide in &manifest.slides {
        hasher.update(slide.id.as_str().as_bytes());
        hasher.update(slide.asset.id.as_str().as_bytes());
        hasher.update(slide.asset.path.as_bytes());

        if let Some(source_text) = &slide.narration.source_text {
            hasher.update(source_text.as_bytes());
        }

        for (language, text) in &slide.narration.text_overrides {
            hasher.update(language.as_str().as_bytes());
            hasher.update(text.as_bytes());
        }

        for (language, path) in &slide.narration.audio_overrides {
            hasher.update(language.as_str().as_bytes());
            hasher.update(path.as_bytes());
        }
    }

    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::{
        AssetId, AssetKind, AssetRef, LanguageTag, ProjectManifest, SlideId, SlideNarration,
        SlideSpec,
    };

    use super::{PlanStage, RenderPlan, WorkspacePaths};

    #[test]
    fn render_plan_includes_cache_and_output_paths() {
        let workspace = WorkspacePaths::new("/tmp/demo");
        let manifest = ProjectManifest::starter("Demo");
        let plan = RenderPlan::build(&workspace, &manifest);

        assert_eq!(plan.output_directory, workspace.out_dir());
        assert_eq!(plan.cache_layout.segments, workspace.segment_cache_dir());
        assert_eq!(
            plan.stages,
            vec![
                PlanStage::ResolveCache,
                PlanStage::RenderSegments,
                PlanStage::AssembleOutputs
            ]
        );
    }

    #[test]
    fn render_plan_adds_translation_and_narration_stages_when_needed() {
        let workspace = WorkspacePaths::new("/tmp/demo");
        let mut manifest = ProjectManifest::starter("Demo");
        manifest
            .output
            .languages
            .push(LanguageTag::new("fr").expect("secondary language should be valid"));
        manifest.slides.push(SlideSpec {
            id: SlideId::new("intro").expect("valid slide id"),
            asset: AssetRef {
                id: AssetId::new("cover").expect("valid asset id"),
                kind: AssetKind::Image,
                path: "assets/slides/01-cover.png".to_owned(),
            },
            narration: SlideNarration {
                source_text: Some("Hello world".to_owned()),
                ..SlideNarration::default()
            },
        });

        let plan = RenderPlan::build(&workspace, &manifest);

        assert_eq!(
            plan.stages,
            vec![
                PlanStage::ResolveCache,
                PlanStage::ResolveTranslations,
                PlanStage::ResolveNarration,
                PlanStage::RenderSegments,
                PlanStage::AssembleOutputs
            ]
        );
    }

    proptest! {
        #[test]
        fn cache_key_seed_changes_when_manifest_content_changes(
            project_name in "[A-Za-z0-9 _-]{1,16}",
            changed_text in "[A-Za-z0-9 ,.?!-]{1,24}"
        ) {
            let workspace = WorkspacePaths::new("/tmp/demo");
            let mut base_manifest = ProjectManifest::starter(project_name);
            base_manifest.slides.push(SlideSpec {
                id: SlideId::new("intro").expect("valid slide id"),
                asset: AssetRef {
                    id: AssetId::new("cover").expect("valid asset id"),
                    kind: AssetKind::Image,
                    path: "assets/slides/01-cover.png".to_owned(),
                },
                narration: SlideNarration {
                    source_text: Some("original".to_owned()),
                    ..SlideNarration::default()
                },
            });

            let base_plan = RenderPlan::build(&workspace, &base_manifest);
            let cloned_plan = RenderPlan::build(&workspace, &base_manifest);
            prop_assert_eq!(base_plan.cache_key_seed.clone(), cloned_plan.cache_key_seed);

            let mut changed_manifest = base_manifest;
            changed_manifest.slides[0].narration.source_text = Some(changed_text);

            let changed_plan = RenderPlan::build(&workspace, &changed_manifest);
            prop_assert_ne!(base_plan.cache_key_seed, changed_plan.cache_key_seed);
        }
    }
}
