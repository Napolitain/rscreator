use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand, ValueEnum};
use rscreator_engine::{Engine, PlanRequest, ProjectRepository, SidecarSyncRequest};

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

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use rscreator_core::{ProjectManifest, RenderPlan, WorkspacePaths};

    use super::{Command, PlanOutputFormat, default_project_name, execute, render_plan_output};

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
}
