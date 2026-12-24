//! Explicit local builds of trusted firmware. Loading an ELF or workspace never runs a command.
//! In a browser the module only describes a build. A helper runs it.
pub mod cargo;
mod job;
mod polyfw;
mod presets;
#[cfg(not(target_family = "wasm"))]
mod process;
mod recipe;
use crate::elf;
pub use job::{Built, Done, Job};
use object::Object;
pub use polyfw::Polyfw;
#[cfg(not(target_family = "wasm"))]
pub use presets::presets;
pub use presets::{Preset, Variable};
#[cfg(not(target_family = "wasm"))]
use process::{Capture, command, run};
pub use recipe::Recipe;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

/// Manifest detection only. This never runs project code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Builder {
    Polyfw,
    Cargo,
    Custom,
    Command,
}

impl Builder {
    pub fn available(dir: &Path) -> Vec<Self> {
        [
            (Self::Polyfw, "polyfw.toml"),
            (Self::Cargo, "Cargo.toml"),
            (Self::Custom, "verlet-build.toml"),
        ]
        .into_iter()
        .filter(|(_, file)| dir.join(file).is_file())
        .map(|(b, _)| b)
        .chain([Self::Command])
        .collect()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cargo => "Cargo",
            Self::Polyfw => "PolyFW",
            Self::Custom => "Preset",
            Self::Command => "Command",
        }
    }
}

/// One immutable invocation. The desktop previews exactly what it will run.
#[derive(Debug, Clone)]
pub struct Plan {
    pub directory: PathBuf,
    pub argv: Vec<String>,
    pub environment: BTreeMap<String, String>,
    pub chip: Option<String>,
    pub speed_khz: Option<u32>,
    output: Output,
}

#[derive(Debug, Clone)]
enum Output {
    Cargo(cargo::Binary),
    Explicit(PathBuf),
    Polyfw {
        firmware: String,
        profile: String,
        path: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputState {
    Created,
    Changed,
    Unchanged,
    CargoReported,
}

/// Use these bytes for indexing and review, even if another build replaces the file.
#[derive(Debug)]
pub struct Artifact {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub diagnostics: String,
    pub state: OutputState,
}

impl Plan {
    pub fn cargo(dir: &Path, bin: &cargo::Binary, opts: &cargo::Options) -> Self {
        let mut argv = vec!["cargo".into()];
        argv.extend(bin.arguments(opts));
        Self {
            directory: dir.into(),
            argv,
            environment: BTreeMap::new(),
            chip: None,
            speed_khz: None,
            output: Output::Cargo(bin.clone()),
        }
    }

    /// Resolve a selected ELF relative to the command's working directory.
    pub fn command(dir: &Path, argv: Vec<String>, elf: &Path) -> Result<Self, String> {
        if argv.first().is_none_or(|s| s.trim().is_empty()) {
            return Err("Enter a build command".into());
        }
        if elf.as_os_str().is_empty() {
            return Err("Choose the output ELF path".into());
        }
        Ok(Self {
            directory: dir.into(),
            argv,
            environment: BTreeMap::new(),
            chip: None,
            speed_khz: None,
            output: Output::Explicit(dir.join(elf)),
        })
    }

    pub fn output(&self) -> Option<&Path> {
        match &self.output {
            Output::Explicit(path) | Output::Polyfw { path, .. } => Some(path),
            Output::Cargo(_) => None,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn build(&self, cancel: &AtomicBool) -> Result<Artifact, String> {
        let (program, args) = self.argv.split_first().ok_or("Missing build command")?;
        let previous = match self.output() {
            Some(p)
                if p.try_exists()
                    .map_err(|e| format!("{}: {e}", p.display()))? =>
            {
                Some(elf::image_digest(&read(p)?))
            }
            _ => None,
        };
        let mut cmd = command(&self.directory, program);
        cmd.args(args).envs(&self.environment);
        let capture = if matches!(self.output, Output::Cargo(_)) {
            Capture::Json
        } else {
            Capture::Log
        };
        let (messages, diagnostics) = run(cmd, cancel, capture)?;
        let resolve = || -> Result<_, String> {
            let path = match &self.output {
                Output::Cargo(bin) => bin.executable(&messages)?,
                Output::Explicit(p) => p.clone(),
                Output::Polyfw {
                    firmware,
                    profile,
                    path,
                } => {
                    let current = Polyfw::discover(&self.directory, cancel)?.plan(
                        &self.directory,
                        firmware,
                        profile,
                    )?;
                    if current.output() != Some(path) || current.chip != self.chip {
                        return Err("PolyFW's output path or chip changed. Refresh the project and rebuild.".into());
                    }
                    path.clone()
                }
            };
            let path = path
                .canonicalize()
                .map_err(|e| format!("Cannot open output ELF {}: {e}", path.display()))?;
            let bytes = read(&path)?;
            let file = object::File::parse(&*bytes)
                .map_err(|e| format!("Invalid output ELF {}: {e}", path.display()))?;
            if !matches!(file, object::File::Elf32(_))
                || file.architecture() != object::Architecture::Arm
                || !file.is_little_endian()
                || file.kind() != object::ObjectKind::Executable
            {
                return Err(format!(
                    "Expected a 32-bit little-endian Arm firmware ELF at {}. Check the target and output path.",
                    path.display()
                ));
            }
            Ok((path, bytes))
        };
        let (path, bytes) = resolve().map_err(|e| format!("{e}\n{diagnostics}"))?;
        let state = match previous {
            None if self.output().is_none() => OutputState::CargoReported,
            None => OutputState::Created,
            Some(digest) if digest == elf::image_digest(&bytes) => OutputState::Unchanged,
            Some(_) => OutputState::Changed,
        };
        Ok(Artifact {
            path,
            bytes,
            diagnostics,
            state,
        })
    }
}

#[cfg(not(target_family = "wasm"))]
fn read(path: &Path) -> Result<Vec<u8>, String> {
    if !path.is_file() {
        return Err(format!("Expected an output file at {}", path.display()));
    }
    elf::read_image(path).map_err(|e| format!("{}: {e}", path.display()))
}
