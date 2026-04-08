use std::path::{Path, PathBuf};

pub const PROJECT_MANIFEST_FILE: &str = "project.yaml";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePaths {
    root: PathBuf,
}

impl WorkspacePaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root.join(PROJECT_MANIFEST_FILE)
    }

    pub fn assets_dir(&self) -> PathBuf {
        self.root.join("assets")
    }

    pub fn slides_dir(&self) -> PathBuf {
        self.assets_dir().join("slides")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn translation_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("translations")
    }

    pub fn tts_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("tts")
    }

    pub fn segment_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("segments")
    }

    pub fn clip_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("clips")
    }

    pub fn render_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("renders")
    }

    pub fn out_dir(&self) -> PathBuf {
        self.root.join("out")
    }

    pub fn required_directories(&self) -> Vec<PathBuf> {
        vec![
            self.assets_dir(),
            self.slides_dir(),
            self.cache_dir(),
            self.translation_cache_dir(),
            self.tts_cache_dir(),
            self.clip_cache_dir(),
            self.segment_cache_dir(),
            self.render_cache_dir(),
            self.out_dir(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::WorkspacePaths;

    #[test]
    fn builds_expected_workspace_layout() {
        let workspace = WorkspacePaths::new("/tmp/project");

        assert_eq!(
            workspace.manifest_path().to_string_lossy(),
            "/tmp/project/project.yaml"
        );
        assert_eq!(
            workspace.slides_dir().to_string_lossy(),
            "/tmp/project/assets/slides"
        );
        assert_eq!(
            workspace.clip_cache_dir().to_string_lossy(),
            "/tmp/project/cache/clips"
        );
        assert_eq!(
            workspace.segment_cache_dir().to_string_lossy(),
            "/tmp/project/cache/segments"
        );
        assert_eq!(workspace.out_dir().to_string_lossy(), "/tmp/project/out");
    }
}
