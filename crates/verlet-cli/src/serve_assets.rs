#[path = "web_bundle.rs"]
mod web_bundle;

use std::{io, path::Path, sync::Arc};

const EMBEDDED: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/embedded.rs"));

/// Read overrides once at startup. Release builds share their static bytes.
#[derive(Clone)]
pub(super) enum Assets {
    Embedded,
    Directory(Arc<[(&'static str, Vec<u8>)]>),
}

impl Assets {
    pub(super) fn load(dir: Option<&Path>) -> io::Result<Self> {
        if let Some(dir) = dir {
            let files = web_bundle::FILES
                .into_iter()
                .map(|name| web_bundle::read(dir, name).map(|data| (name, data)))
                .collect::<io::Result<_>>()?;
            return Ok(Self::Directory(files));
        }
        if EMBEDDED.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no embedded viewer in this build. Use --assets <bundle directory> or a Verlet binary with the viewer",
            ));
        }
        Ok(Self::Embedded)
    }

    pub(super) fn get(&self, name: &str) -> Option<&[u8]> {
        match self {
            Self::Embedded => EMBEDDED
                .iter()
                .find(|(key, _)| *key == name)
                .map(|row| row.1),
            Self::Directory(files) => files
                .iter()
                .find(|(key, _)| *key == name)
                .map(|row| row.1.as_slice()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_known_files_are_loaded_and_the_snapshot_is_immutable() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        assert!(Assets::load(Some(dir)).is_err());
        for name in web_bundle::FILES {
            fs::write(dir.join(name), "test").unwrap();
        }
        fs::write(dir.join("private.txt"), "secret").unwrap();
        assert!(Assets::load(Some(dir)).is_err());
        fs::write(dir.join("verlet_web_bg.wasm"), b"\0asm").unwrap();
        fs::write(dir.join("live.js"), " ").unwrap();
        assert!(Assets::load(Some(dir)).is_err());
        fs::write(dir.join("live.js"), "test").unwrap();
        let assets = Assets::load(Some(dir)).unwrap();
        drop(temp);
        assert_eq!(assets.get("live.html"), Some(&b"test"[..]));
        assert_eq!(assets.get("private.txt"), None);
        assert_eq!(assets.get("../live.html"), None);
    }
}
