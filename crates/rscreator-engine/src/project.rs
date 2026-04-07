use std::{fs, path::Path};

use rscreator_core::{ProjectManifest, WorkspacePaths};

use crate::EngineError;

#[derive(Debug, Clone)]
pub struct LoadedProject {
    pub workspace: WorkspacePaths,
    pub manifest: ProjectManifest,
}

#[derive(Debug, Default, Clone)]
pub struct ProjectRepository;

pub trait ProjectStore: Clone + Send + Sync + 'static {
    fn initialize(&self, root: &Path, project_name: &str) -> Result<LoadedProject, EngineError>;
    fn load(&self, root: &Path) -> Result<LoadedProject, EngineError>;
    fn save_manifest(
        &self,
        workspace: &WorkspacePaths,
        manifest: &ProjectManifest,
    ) -> Result<(), EngineError>;
}

impl ProjectRepository {
    pub fn initialize(
        root: impl AsRef<Path>,
        project_name: impl Into<String>,
    ) -> Result<LoadedProject, EngineError> {
        <Self as ProjectStore>::initialize(&Self, root.as_ref(), &project_name.into())
    }

    pub fn load(root: impl AsRef<Path>) -> Result<LoadedProject, EngineError> {
        <Self as ProjectStore>::load(&Self, root.as_ref())
    }

    pub fn save_manifest(
        workspace: &WorkspacePaths,
        manifest: &ProjectManifest,
    ) -> Result<(), EngineError> {
        <Self as ProjectStore>::save_manifest(&Self, workspace, manifest)
    }
}

impl ProjectStore for ProjectRepository {
    fn initialize(&self, root: &Path, project_name: &str) -> Result<LoadedProject, EngineError> {
        let workspace = WorkspacePaths::new(root.to_path_buf());
        let manifest_path = workspace.manifest_path();

        if manifest_path.exists() {
            return Err(EngineError::ManifestAlreadyExists(manifest_path));
        }

        for directory in workspace.required_directories() {
            fs::create_dir_all(&directory).map_err(|source| EngineError::CreateDirectory {
                path: directory.clone(),
                source,
            })?;
        }

        let manifest = ProjectManifest::starter(project_name.to_owned());
        self.save_manifest(&workspace, &manifest)?;

        Ok(LoadedProject {
            workspace,
            manifest,
        })
    }

    fn load(&self, root: &Path) -> Result<LoadedProject, EngineError> {
        let workspace = WorkspacePaths::new(root.to_path_buf());
        let manifest_path = workspace.manifest_path();

        let manifest_source = fs::read_to_string(&manifest_path).map_err(|source| match source
            .kind()
        {
            std::io::ErrorKind::NotFound => EngineError::ManifestNotFound(manifest_path.clone()),
            _ => EngineError::ReadManifest {
                path: manifest_path.clone(),
                source,
            },
        })?;

        let manifest: ProjectManifest =
            serde_yaml::from_str(&manifest_source).map_err(|source| {
                EngineError::ParseManifest {
                    path: manifest_path.clone(),
                    source,
                }
            })?;

        manifest.validate()?;

        Ok(LoadedProject {
            workspace,
            manifest,
        })
    }

    fn save_manifest(
        &self,
        workspace: &WorkspacePaths,
        manifest: &ProjectManifest,
    ) -> Result<(), EngineError> {
        manifest.validate()?;

        let manifest_path = workspace.manifest_path();
        let rendered_manifest =
            serde_yaml::to_string(manifest).map_err(|source| EngineError::SerializeManifest {
                path: manifest_path.clone(),
                source,
            })?;

        fs::write(&manifest_path, rendered_manifest).map_err(|source| EngineError::WriteManifest {
            path: manifest_path,
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use crate::{PlanRequest, ProjectRepository, planner::Engine};

    #[test]
    fn initialize_creates_workspace_and_manifest() {
        let temp_dir = tempdir().expect("create tempdir");
        let project = ProjectRepository::initialize(temp_dir.path(), "Demo").expect("init project");

        assert!(project.workspace.manifest_path().exists());
        assert!(project.workspace.slides_dir().exists());
    }

    #[test]
    fn engine_can_plan_initialized_project() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("init project");

        let plan = Engine::new()
            .plan(PlanRequest::new(temp_dir.path()))
            .expect("plan project");

        assert_eq!(plan.project_name, "Demo");
        assert_eq!(plan.slide_count, 0);
    }
}
