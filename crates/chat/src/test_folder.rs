//! For tests, here and in the crates that use this one.

use std::path::{Path, PathBuf};

/// A folder of a test's own under the system's temporary one. It goes with the value, so also
/// when the test fails: declare it before what keeps files open in it.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("backseat-test-{name}-{}", crate::model::random_id()));
        std::fs::create_dir_all(&dir).expect("a folder for the test");
        Folder(dir)
    }
}

impl std::ops::Deref for Folder {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Folder {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::Folder;

    #[test]
    fn it_goes_also_with_a_failed_test() {
        let (tell, told) = std::sync::mpsc::channel();
        let failed = std::thread::spawn(move || {
            let f = Folder::new("failed");
            std::fs::write(f.join("a"), "b").unwrap();
            tell.send(f.to_path_buf()).unwrap();
            assert!(!f.join("a").exists(), "a test's own");
        });
        assert!(failed.join().is_err());
        assert!(!told.recv().unwrap().exists());
    }
}
