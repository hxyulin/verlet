//! The application that hosts this workbench also updates it.
use semver::Version;
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Package {}

impl Package {
    pub fn current() -> Option<Self> {
        None
    }
}

#[derive(Default)]
pub struct Progress {
    pub cancelled: AtomicBool,
    pub bytes: AtomicU64,
}

pub enum Source {
    Cache,
    GitHub,
}

pub fn download(
    _: &Path,
    package: Package,
    _: &Version,
    _: Source,
    _: &Progress,
) -> Result<PathBuf, String> {
    match package {}
}
