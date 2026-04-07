use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand, ValueEnum};
use rscreator_engine::{
    CommandRunner, Engine, OpenAiProvider, PlanRequest, ProjectRepository, RenderRequest,
    SidecarSyncRequest, SpeechSynthesizer, SystemCommandRunner, Translator,
};

#[derive(Debug, Parser)]
#[command(name = "rscreator")]
#[command(about = "Library-first local video project scaffolding for rscreator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Initialize a new project-owned rscreator workspace.
    Init {
        /// Directory to initialize.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Project display name written to the manifest.
        #[arg(long)]
        name: Option<String>,
    },
    /// Load the manifest and print the derived render plan.
    Plan {
        /// Project root containing project.yaml.
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Output format for the plan.
        #[arg(long, value_enum, default_value_t = PlanOutputFormat::Text)]
        format: PlanOutputFormat,
    },
    /// Scan gocreator-style sidecars and rewrite the manifest slides explicitly.
    Sync {
        /// Project root containing project.yaml.
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
    /// Render the project with the current local backend.
    Render {
        /// Project root containing project.yaml.
        #[arg(long, default_value = ".")]
        path: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum PlanOutputFormat {
    Text,
    Json,
    Yaml,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let output = execute(cli.command).await?;

    println!("{output}");
    Ok(())
}

async fn execute(command: Command) -> Result<String, Box<dyn std::error::Error>> {
    let openai = OpenAiProvider::from_env()?;
    execute_with(command, &openai, &openai, &SystemCommandRunner).await
}

async fn execute_with<T, U, C>(
    command: Command,
    translator: &T,
    synthesizer: &U,
    command_runner: &C,
) -> Result<String, Box<dyn std::error::Error>>
where
    T: Translator,
    U: SpeechSynthesizer,
    C: CommandRunner,
{
    match command {
        Command::Init { path, name } => {
            let project_name = name.unwrap_or_else(|| default_project_name(&path));
            let project = ProjectRepository::initialize(&path, project_name)?;
            Ok(format!(
                "Initialized rscreator workspace at {}\nManifest: {}",
                project.workspace.root().display(),
                project.workspace.manifest_path().display()
            ))
        }
        Command::Plan { path, format } => {
            let engine = Engine::new();
            let plan = engine.plan(PlanRequest::new(&path))?;
            render_plan_output(&plan, format)
        }
        Command::Sync { path } => {
            let engine = Engine::new();
            let summary = engine.sync_sidecars(SidecarSyncRequest::new(&path))?;
            Ok(format!(
                "Synced manifest at {}\nSlides directory: {}\nSlides: {}\nSource texts: {}\nText overrides: {}\nAudio overrides: {}",
                summary.manifest_path.display(),
                summary.slides_directory.display(),
                summary.slide_count,
                summary.source_text_count,
                summary.text_override_count,
                summary.audio_override_count
            ))
        }
        Command::Render { path } => {
            let engine = Engine::new();
            let summary = engine.render(
                RenderRequest::new(&path),
                translator,
                synthesizer,
                command_runner,
            )?;
            Ok(format_render_summary(&summary))
        }
    }
}

fn default_project_name(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "rscreator-project".to_owned())
}

fn render_plan_output(
    plan: &rscreator_core::RenderPlan,
    format: PlanOutputFormat,
) -> Result<String, Box<dyn std::error::Error>> {
    let output = match format {
        PlanOutputFormat::Text => render_text_plan(plan),
        PlanOutputFormat::Json => serde_json::to_string_pretty(plan)?,
        PlanOutputFormat::Yaml => serde_yaml::to_string(plan)?,
    };

    Ok(output)
}

fn render_text_plan(plan: &rscreator_core::RenderPlan) -> String {
    [
        format!("Project: {}", plan.project_name),
        format!("Root: {}", plan.project_root.display()),
        format!("Manifest: {}", plan.manifest_path.display()),
        format!("Input language: {}", plan.input_language),
        format!(
            "Output languages: {}",
            plan.output_languages
                .iter()
                .map(|language| language.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        format!("Slides: {}", plan.slide_count),
        format!("Output directory: {}", plan.output_directory.display()),
        format!("Cache seed: {}", plan.cache_key_seed),
        format!(
            "Stages: {}",
            plan.stages
                .iter()
                .map(|stage| format!("{stage:?}"))
                .collect::<Vec<_>>()
                .join(" -> ")
        ),
    ]
    .join("\n")
}

fn format_render_summary(summary: &rscreator_engine::RenderSummary) -> String {
    let outputs = summary
        .outputs
        .iter()
        .map(|output| format!("{} -> {}", output.language, output.output_path.display()))
        .collect::<Vec<_>>()
        .join("\n");

    format!(
        "Rendered project at {}\nOutputs:\n{}\nRendered segments: {}\nRendered outputs: {}\nSegment cache hits: {}\nRender cache hits: {}",
        summary.project_root.display(),
        outputs,
        summary.rendered_segments,
        summary.rendered_outputs,
        summary.segment_cache_hits,
        summary.render_cache_hits
    )
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, process::Command as ProcessCommand, sync::Mutex};

    use tempfile::tempdir;

    use rscreator_core::{LanguageTag, ProjectManifest, RenderPlan, WorkspacePaths};
    use rscreator_engine::{
        CommandRunner, EngineError, SpeechRequest, SpeechSynthesizer, TranslationRequest,
        Translator,
    };

    use super::{
        Command, PlanOutputFormat, default_project_name, execute, execute_with, render_plan_output,
    };

    #[test]
    fn default_project_name_uses_last_path_component() {
        assert_eq!(
            default_project_name(std::path::Path::new("/tmp/example-project")),
            "example-project"
        );
    }

    #[test]
    fn default_project_name_falls_back_for_root_paths() {
        assert_eq!(
            default_project_name(std::path::Path::new("/")),
            "rscreator-project"
        );
    }

    #[test]
    fn render_plan_output_supports_text_json_and_yaml() {
        let workspace = WorkspacePaths::new("/tmp/demo");
        let manifest = ProjectManifest::starter("Demo");
        let plan = RenderPlan::build(&workspace, &manifest);

        let text = render_plan_output(&plan, PlanOutputFormat::Text).expect("text output");
        let json = render_plan_output(&plan, PlanOutputFormat::Json).expect("json output");
        let yaml = render_plan_output(&plan, PlanOutputFormat::Yaml).expect("yaml output");

        assert!(text.contains("Project: Demo"));
        assert!(json.contains("\"project_name\": \"Demo\""));
        assert!(yaml.contains("project_name: Demo"));
    }

    #[tokio::test]
    async fn execute_init_creates_workspace() {
        let temp_dir = tempdir().expect("create tempdir");
        let project_root = temp_dir.path().join("demo");

        let output = execute(Command::Init {
            path: project_root.clone(),
            name: Some("Demo".to_owned()),
        })
        .await
        .expect("init command should succeed");

        assert!(output.contains("Initialized rscreator workspace"));
        assert!(project_root.join("project.yaml").exists());
    }

    #[tokio::test]
    async fn execute_plan_renders_json_output() {
        let temp_dir = tempdir().expect("create tempdir");
        let project_root = temp_dir.path().join("demo");

        execute(Command::Init {
            path: project_root.clone(),
            name: Some("Demo".to_owned()),
        })
        .await
        .expect("init command should succeed");

        let output = execute(Command::Plan {
            path: project_root,
            format: PlanOutputFormat::Json,
        })
        .await
        .expect("plan command should succeed");

        assert!(output.contains("\"project_name\": \"Demo\""));
        assert!(output.contains("\"cache_layout\""));
    }

    #[tokio::test]
    async fn execute_sync_updates_manifest_from_sidecars() {
        let temp_dir = tempdir().expect("create tempdir");
        let project_root = temp_dir.path().join("demo");

        execute(Command::Init {
            path: project_root.clone(),
            name: Some("Demo".to_owned()),
        })
        .await
        .expect("init command should succeed");

        let slides_dir = project_root.join("assets/slides");
        std::fs::write(slides_dir.join("01-cover.png"), "image").expect("write slide");
        std::fs::write(slides_dir.join("01-cover.txt"), "Hello world").expect("write text");
        std::fs::write(slides_dir.join("01-cover.fr.txt"), "Bonjour").expect("write text");

        let output = execute(Command::Sync {
            path: project_root.clone(),
        })
        .await
        .expect("sync command should succeed");

        let plan = rscreator_engine::Engine::new()
            .plan(rscreator_engine::PlanRequest::new(&project_root))
            .expect("plan project");

        assert!(output.contains("Slides: 1"));
        assert_eq!(plan.slide_count, 1);
        assert_eq!(plan.slides[0].source_text_present, true);
        assert_eq!(plan.slides[0].text_override_languages.len(), 1);
    }

    #[derive(Default)]
    struct NoopTranslator;

    impl Translator for NoopTranslator {
        fn translate(&self, _request: &TranslationRequest) -> Result<String, EngineError> {
            Err(EngineError::Provider {
                kind: "translation",
                message: "unexpected translation call".to_owned(),
            })
        }
    }

    #[derive(Default)]
    struct NoopSpeechSynthesizer;

    impl SpeechSynthesizer for NoopSpeechSynthesizer {
        fn synthesize(&self, _request: &SpeechRequest) -> Result<Vec<u8>, EngineError> {
            Err(EngineError::Provider {
                kind: "speech",
                message: "unexpected speech call".to_owned(),
            })
        }
    }

    #[derive(Default)]
    struct MockCommandRunner {
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl CommandRunner for MockCommandRunner {
        fn run(&self, program: &str, args: &[String]) -> Result<(), EngineError> {
            self.calls
                .lock()
                .expect("lock calls")
                .push((program.to_owned(), args.to_vec()));
            if let Some(output_path) = args.last() {
                let output_path = PathBuf::from(output_path);
                if let Some(parent) = output_path.parent() {
                    fs::create_dir_all(parent).expect("create output dir");
                }
                fs::write(output_path, "video").expect("write output");
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn execute_render_renders_prerecorded_project() {
        let temp_dir = tempdir().expect("create tempdir");
        let project_root = temp_dir.path().join("demo");

        execute(Command::Init {
            path: project_root.clone(),
            name: Some("Demo".to_owned()),
        })
        .await
        .expect("init command should succeed");

        let slides_dir = project_root.join("assets/slides");
        fs::write(slides_dir.join("slide1.png"), "image-1").expect("write slide 1");
        fs::write(slides_dir.join("slide2.png"), "image-2").expect("write slide 2");
        fs::write(slides_dir.join("slide1.wav"), "audio-1").expect("write audio 1");
        fs::write(slides_dir.join("slide2.wav"), "audio-2").expect("write audio 2");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.slides = vec![
            rscreator_core::SlideSpec {
                id: rscreator_core::SlideId::new("slide1").expect("valid slide id"),
                asset: rscreator_core::AssetRef {
                    id: rscreator_core::AssetId::new("asset1").expect("valid asset id"),
                    kind: rscreator_core::AssetKind::Image,
                    path: "assets/slides/slide1.png".to_owned(),
                },
                narration: rscreator_core::SlideNarration {
                    audio_overrides: [(
                        LanguageTag::new("en").expect("valid language"),
                        "assets/slides/slide1.wav".to_owned(),
                    )]
                    .into_iter()
                    .collect(),
                    ..rscreator_core::SlideNarration::default()
                },
            },
            rscreator_core::SlideSpec {
                id: rscreator_core::SlideId::new("slide2").expect("valid slide id"),
                asset: rscreator_core::AssetRef {
                    id: rscreator_core::AssetId::new("asset2").expect("valid asset id"),
                    kind: rscreator_core::AssetKind::Image,
                    path: "assets/slides/slide2.png".to_owned(),
                },
                narration: rscreator_core::SlideNarration {
                    audio_overrides: [(
                        LanguageTag::new("en").expect("valid language"),
                        "assets/slides/slide2.wav".to_owned(),
                    )]
                    .into_iter()
                    .collect(),
                    ..rscreator_core::SlideNarration::default()
                },
            },
        ];
        rscreator_engine::ProjectRepository::save_manifest(
            &WorkspacePaths::new(&project_root),
            &manifest,
        )
        .expect("save manifest");

        let command_runner = MockCommandRunner::default();
        let output = execute_with(
            Command::Render {
                path: project_root.clone(),
            },
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .await
        .expect("render command should succeed");

        assert!(output.contains("Rendered segments: 2"));
        assert!(project_root.join("out/output-en.mp4").exists());
        assert_eq!(command_runner.calls.lock().expect("lock calls").len(), 3);
    }

    #[tokio::test]
    async fn execute_render_runs_with_system_ffmpeg_when_available() {
        let ffmpeg_available = ProcessCommand::new("ffmpeg")
            .arg("-version")
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !ffmpeg_available {
            return;
        }

        let temp_dir = tempdir().expect("create tempdir");
        let project_root = temp_dir.path().join("demo");

        execute(Command::Init {
            path: project_root.clone(),
            name: Some("Demo".to_owned()),
        })
        .await
        .expect("init command should succeed");

        let slides_dir = project_root.join("assets/slides");
        fs::write(slides_dir.join("slide1.png"), tiny_png_bytes()).expect("write slide image");
        fs::write(slides_dir.join("slide1.wav"), tiny_wav_bytes()).expect("write wav audio");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("slide1").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("asset1").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Image,
                path: "assets/slides/slide1.png".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                audio_overrides: [(
                    LanguageTag::new("en").expect("valid language"),
                    "assets/slides/slide1.wav".to_owned(),
                )]
                .into_iter()
                .collect(),
                ..rscreator_core::SlideNarration::default()
            },
        }];
        rscreator_engine::ProjectRepository::save_manifest(
            &WorkspacePaths::new(&project_root),
            &manifest,
        )
        .expect("save manifest");

        let output = execute(Command::Render {
            path: project_root.clone(),
        })
        .await
        .expect("render command should succeed");

        let rendered = project_root.join("out/output-en.mp4");
        let metadata = fs::metadata(&rendered).expect("rendered output metadata");

        assert!(output.contains("Rendered project"));
        assert!(metadata.len() > 0);
    }

    fn tiny_png_bytes() -> &'static [u8] {
        &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08,
            0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
            0xB1, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    fn tiny_wav_bytes() -> &'static [u8] {
        &[
            0x52, 0x49, 0x46, 0x46, 0x26, 0x00, 0x00, 0x00, 0x57, 0x41, 0x56, 0x45, 0x66, 0x6D,
            0x74, 0x20, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x40, 0x1F, 0x00, 0x00,
            0x80, 0x3E, 0x00, 0x00, 0x02, 0x00, 0x10, 0x00, 0x64, 0x61, 0x74, 0x61, 0x02, 0x00,
            0x00, 0x00, 0x00, 0x00,
        ]
    }
}
