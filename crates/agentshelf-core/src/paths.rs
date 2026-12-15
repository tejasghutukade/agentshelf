use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Where agentshelf keeps its own data. User files are never stored here,
/// only derived data (the database) and downloaded models.
#[derive(Debug, Clone)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    /// Platform default: `~/Library/Application Support/io.github.tejasghutukade.agentshelf` on
    /// macOS, `%APPDATA%\agentshelf\app\data` on Windows.
    ///
    /// The `AGENTSHELF_HOME` environment variable overrides it (tests, portable
    /// installs, multiple profiles).
    pub fn discover() -> Result<Self> {
        if let Some(home) = std::env::var_os("AGENTSHELF_HOME") {
            return Ok(Self::at(PathBuf::from(home)));
        }
        let dirs =
            directories::ProjectDirs::from("io.github", "tejasghutukade", "agentshelf").ok_or(Error::NoHomeDir)?;
        Ok(Self::at(dirs.data_dir().to_path_buf()))
    }

    /// Use an explicit root directory.
    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The single SQLite database file.
    pub fn database(&self) -> PathBuf {
        self.root.join("agentshelf.db")
    }

    /// Downloaded models, shared by all collections.
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// Create the root and subdirectories if missing.
    pub fn ensure(&self) -> Result<()> {
        for dir in [self.root.clone(), self.models_dir()] {
            std::fs::create_dir_all(&dir).map_err(|source| Error::Io { path: dir, source })?;
        }
        Ok(())
    }
}
