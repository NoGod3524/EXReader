// SPDX-License-Identifier: MIT

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Each guard owns only the directory it created, even after PID reuse.
pub(super) struct TestDir(PathBuf);

pub(super) fn temp_dir() -> TestDir {
    static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
    let root = std::env::temp_dir();
    let pid = std::process::id();
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("exreader-cli-{pid}-{id}"));
        match fs::create_dir(&path) {
            Ok(()) => return TestDir(path),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => panic!("cannot create {}: {err}", path.display()),
        }
    }
}

impl std::ops::Deref for TestDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
