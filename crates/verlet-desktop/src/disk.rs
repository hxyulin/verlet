//! The files that the workbench opens and saves. The desktop uses the file
//! system. A browser build keeps in memory what its page has read, and hands
//! every saved file to the page.
//!
//! Firmware builds, the updater and the watch recorder of this process are
//! desktop only and use the file system directly.

#[cfg(not(target_family = "wasm"))]
pub use native::*;
#[cfg(target_family = "wasm")]
pub use page::*;

#[cfg(not(target_family = "wasm"))]
mod native {
    pub use std::{
        fs::{File, canonicalize, create_dir_all, read},
        io::Result,
        path::absolute,
    };
    use std::{
        io::{BufWriter, Write as _},
        path::Path,
    };

    /// A new file that grows while a recorder runs.
    pub type Output = BufWriter<File>;

    /// Fails if the file exists.
    pub fn create(path: &Path) -> Result<Output> {
        File::create_new(path).map(BufWriter::new)
    }

    pub fn close(mut output: Output, _: &Path) -> Result<()> {
        output.flush()
    }

    pub fn open(path: impl AsRef<Path>) -> Result<File> {
        File::open(path)
    }

    pub fn exists(path: &Path) -> bool {
        path.exists()
    }

    pub fn is_file(path: &Path) -> bool {
        path.is_file()
    }

    /// Complete new contents beside their destination, which stays unchanged
    /// until [`Self::replace`] or [`Self::create`].
    pub struct Staged(tempfile::NamedTempFile);

    pub fn stage(folder: &Path, bytes: &[u8]) -> Result<Staged> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(bytes)?;
        Ok(Staged(file))
    }

    impl Staged {
        /// Reach the disk before the new contents take the file's name.
        pub fn sync(&self) -> Result<()> {
            self.0.as_file().sync_all()
        }

        pub fn replace(self, path: &Path) -> Result<()> {
            self.0.persist(path).map(drop).map_err(|e| e.error)
        }

        /// Fails if the file exists.
        pub fn create(self, path: &Path) -> Result<()> {
            self.0
                .persist_noclobber(path)
                .map(drop)
                .map_err(|e| e.error)
        }
    }
}

#[cfg(target_family = "wasm")]
mod page {
    use std::{
        collections::HashMap,
        io::{Cursor, ErrorKind, Result},
        path::{Component, Path, PathBuf},
        sync::{Arc, LazyLock, Mutex, MutexGuard},
    };

    /// The page may know that a file exists without its contents.
    type Files = HashMap<PathBuf, Option<Arc<[u8]>>>;
    pub type File = Cursor<Arc<[u8]>>;
    /// A new file that stays in memory until it is complete.
    pub type Output = Cursor<Vec<u8>>;

    pub fn create(_: &Path) -> Result<Output> {
        Ok(Output::default())
    }

    pub fn close(output: Output, path: &Path) -> Result<()> {
        Staged(output.into_inner()).replace(path)
    }

    fn files() -> MutexGuard<'static, Files> {
        static FILES: LazyLock<Mutex<Files>> = LazyLock::new(Mutex::default);
        FILES.lock().expect("files poisoned")
    }

    /// Keep a file that the page has read.
    pub fn insert(path: PathBuf, bytes: Vec<u8>) {
        files().insert(path, Some(bytes.into()));
    }

    /// Whether a file that the page has not read exists.
    pub fn mark(path: &Path, exists: bool) {
        let mut files = files();
        if exists {
            files.entry(path.to_owned()).or_default();
        } else if files.get(path).is_some_and(Option::is_none) {
            files.remove(path);
        }
    }

    /// Forget a file that the page no longer has.
    pub fn remove(path: &Path) {
        files().remove(path);
    }

    fn get(path: &Path) -> Result<Arc<[u8]>> {
        let path = canonicalize(path)?;
        let found = files().get(&path).cloned().flatten();
        found.ok_or_else(|| ErrorKind::NotFound.into())
    }

    pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
        get(path.as_ref()).map(|bytes| bytes.to_vec())
    }

    pub fn exists(path: &Path) -> bool {
        get(path).is_ok()
    }

    pub fn is_file(path: &Path) -> bool {
        exists(path)
    }

    pub fn create_dir_all(_: &Path) -> Result<()> {
        Ok(())
    }

    /// The path without `.` and `..`. The page returns no links.
    pub fn canonicalize(path: impl AsRef<Path>) -> Result<PathBuf> {
        let mut real = PathBuf::from("/");
        for part in path.as_ref().components() {
            match part {
                Component::Normal(name) => real.push(name),
                Component::ParentDir => drop(real.pop()),
                _ => {}
            }
        }
        Ok(real)
    }

    pub fn absolute(path: impl AsRef<Path>) -> Result<PathBuf> {
        canonicalize(path)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<File> {
        get(path.as_ref()).map(Cursor::new)
    }

    pub struct Staged(Vec<u8>);

    pub fn stage(_: &Path, bytes: &[u8]) -> Result<Staged> {
        Ok(Staged(bytes.to_vec()))
    }

    impl Staged {
        pub fn sync(&self) -> Result<()> {
            Ok(())
        }

        /// The page saves the file later and reports a failure then.
        pub fn replace(self, path: &Path) -> Result<()> {
            let path = canonicalize(path)?;
            insert(path.clone(), self.0.clone());
            crate::shell::save(path, self.0);
            Ok(())
        }

        pub fn create(self, path: &Path) -> Result<()> {
            if files().contains_key(&canonicalize(path)?) {
                return Err(ErrorKind::AlreadyExists.into());
            }
            self.replace(path)
        }
    }
}
