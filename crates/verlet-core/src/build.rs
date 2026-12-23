//! Explicit local builds of trusted firmware. Loading an ELF or workspace never runs a command.
pub mod cargo;
mod presets;
pub use presets::{Preset, Variable, presets};
mod polyfw;
use crate::elf;
use command_group::CommandGroup;
use object::Object;
pub use polyfw::Polyfw;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

fn command(dir: &Path, program: &str) -> Command {
    // cargo run injects the host toolchain and an absolute path to its own Cargo.
    // Let rustup resolve the firmware toolchain from the selected directory.
    let launched_by_cargo = env::var_os("CARGO_MANIFEST_DIR").is_some();
    let mut cmd = if program == "cargo" && !launched_by_cargo {
        Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
    } else {
        Command::new(program)
    };
    // Let Cargo set CARGO for its own children, even if a wrapper launched it.
    cmd.env_remove("CARGO");
    if launched_by_cargo {
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy();
            if name == "RUSTUP_TOOLCHAIN"
                || name.starts_with("CARGO_PKG_")
                || name.starts_with("CARGO_MANIFEST_")
            {
                cmd.env_remove(key);
            }
        }
    }
    // GUI launchers often give the application only the system PATH.
    let mut paths: Vec<_> = env::var_os("PATH")
        .map(|v| env::split_paths(&v).collect())
        .unwrap_or_default();
    if let Some(home) = env::var_os("CARGO_HOME") {
        paths.push(PathBuf::from(home).join("bin"));
    }
    if let Some(home) = env::home_dir() {
        paths.push(home.join(".cargo/bin"));
    }
    if let Ok(path) = env::join_paths(paths) {
        cmd.env("PATH", path);
    }
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

// Drain both pipes even after a limit is hit. Never select an artifact from a
// truncated message stream. Keep the end of stderr where Cargo explains failures.
fn stdout(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    const MAX: u64 = 32 << 20;
    let mut bytes = Vec::new();
    pipe.by_ref().take(MAX + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX {
        io::copy(&mut pipe, &mut io::sink())?;
        return Err(io::Error::other("Build metadata exceeds 32 MiB"));
    }
    Ok(bytes)
}

fn tail(mut pipe: impl Read) -> io::Result<String> {
    const MAX: usize = 64 << 10;
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    let mut truncated = false;
    loop {
        let n = pipe.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        if bytes.len() > MAX {
            bytes.drain(..bytes.len() - MAX);
            truncated = true;
        }
    }
    let prefix = if truncated {
        "[earlier output omitted]\n"
    } else {
        ""
    };
    Ok(format!(
        "{prefix}{}",
        String::from_utf8_lossy(&bytes).trim_end()
    ))
}

#[derive(Clone, Copy)]
enum Capture {
    Json,
    Log,
}

fn run(
    mut cmd: Command,
    cancel: &AtomicBool,
    capture: Capture,
) -> Result<(Vec<u8>, String), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Build cancelled".into());
    }
    let label = format!(
        "{:?} {:?} in {}",
        cmd.get_program(),
        cmd.get_args().collect::<Vec<_>>(),
        cmd.get_current_dir().unwrap_or(Path::new(".")).display()
    );
    let mut child = cmd
        .group_spawn()
        .map_err(|e| format!("Cannot start {label}: {e}"))?;
    let out = child.inner().stdout.take().expect("piped stdout");
    let err = child.inner().stderr.take().expect("piped stderr");
    thread::scope(|scope| {
        let messages = scope.spawn(move || match capture {
            Capture::Json => stdout(out),
            Capture::Log => tail(out).map(String::into_bytes),
        });
        let log = scope.spawn(move || tail(err));
        let status = loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Build cancelled".into());
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(40)),
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(e.to_string());
                }
            }
        };
        let mut diagnostics = log
            .join()
            .map_err(|_| "Build stderr reader failed")?
            .map_err(|e| e.to_string())?;
        let messages = messages.join().map_err(|_| "Build stdout reader failed")?;
        if (matches!(capture, Capture::Log) || (!status.success() && diagnostics.is_empty()))
            && let Ok(bytes) = &messages
        {
            // Even a metadata query can explain a failure on stdout.
            let text = if matches!(capture, Capture::Log) {
                String::from_utf8_lossy(bytes).into_owned()
            } else {
                tail(bytes.as_slice()).map_err(|e| e.to_string())?
            };
            if !text.is_empty() {
                if !diagnostics.is_empty() {
                    diagnostics.push('\n');
                }
                diagnostics.push_str(&text);
            }
        }
        if !status.success() {
            let prefix = if diagnostics.is_empty() {
                String::new()
            } else {
                format!("{diagnostics}\n\n")
            };
            return Err(format!("{prefix}Build failed ({status})\n{label}"));
        }
        Ok((messages.map_err(|e| format!("{label}: {e}"))?, diagnostics))
    })
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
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

fn read(path: &Path) -> Result<Vec<u8>, String> {
    if !path.is_file() {
        return Err(format!("Expected an output file at {}", path.display()));
    }
    elf::read_image(path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagnostics_keep_the_final_error() {
        let log = tail(format!("{}final message", "a".repeat(100_000)).as_bytes()).unwrap();
        assert!(log.starts_with("[earlier output omitted]"));
        assert!(log.ends_with("final message"));
        assert!(log.len() < 66000);
    }

    #[cfg(unix)]
    #[test]
    fn cancelling_a_group_also_closes_its_descendants_pipes() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 10 & wait"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let cancel = AtomicBool::new(false);
        let start = std::time::Instant::now();
        thread::scope(|s| {
            s.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            });
            assert_eq!(
                run(cmd, &cancel, Capture::Log).unwrap_err(),
                "Build cancelled"
            );
        });
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
