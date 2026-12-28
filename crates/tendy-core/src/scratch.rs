//! A scratch folder under the system temp folder, removed when its guard drops.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// An empty folder named `<name>-<pid>-<n>`, deleted when this guard drops — on success, on a
/// failed assertion and while a panic unwinds. `name` must identify the test, and each call gets
/// its own folder even within one process.
pub struct TempDir {
    root: PathBuf,
}

impl TempDir {
    /// Removes any leftover folder of that name, recreates it empty and guards its removal.
    /// `name` must be one plain path component: not empty, with no `/`, `\` or `..`.
    #[must_use]
    pub fn new(name: &str) -> TempDir {
        debug_assert!(
            !name.is_empty() && !name.contains(['/', '\\']) && !name.contains(".."),
            "scratch name must be one plain path component: {name:?}"
        );
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let serial = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("{name}-{}-{serial}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("the scratch folder is writable");
        TempDir { root }
    }

    /// The folder itself.
    pub fn path(&self) -> &Path {
        &self.root
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl std::ops::Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.root
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_the_guard_removes_the_folder_and_its_files() {
        let dir = TempDir::new("tendyemu-tempdir-guard");
        let path = dir.path().to_path_buf();
        assert!(path.is_dir(), "the folder exists while the guard lives");
        std::fs::write(dir.join("file"), b"x").expect("the file is writable");
        drop(dir);
        assert!(!path.exists(), "the guard removed the folder and its files");
    }
}
