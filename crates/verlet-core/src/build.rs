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
};
use web_time::Duration;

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
    if let Ok(path) = env::join_paths(build_paths(env::var_os("PATH").as_deref())) {
        cmd.env("PATH", path);
    }
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

// Keep the caller's toolchain first. Finder can supply only the system PATH,
// and plfw needs to find Cargo even when plfw itself is in ~/.cargo/bin.
fn build_paths(inherited: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut paths: Vec<_> = inherited.into_iter().flat_map(env::split_paths).collect();
    #[cfg(target_os = "macos")]
    if paths.iter().all(|p| {
        matches!(
            p.to_str(),
            Some("/usr/bin" | "/bin" | "/usr/sbin" | "/sbin")
        )
    }) {
        static LOGIN: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
        paths.extend_from_slice(LOGIN.get_or_init(|| login_paths().unwrap_or_default()));
    }
    if let Some(home) = env::var_os("CARGO_HOME") {
        paths.push(PathBuf::from(home).join("bin"));
    }
    if let Some(home) = env::home_dir() {
        paths.push(home.join(".cargo/bin"));
        #[cfg(target_os = "macos")]
        paths.push(home.join(".local/bin"));
    }
    #[cfg(target_os = "macos")]
    for prefix in ["/opt/homebrew", "/usr/local"] {
        paths.push(Path::new(prefix).join("opt/rustup/bin"));
        paths.push(Path::new(prefix).join("bin"));
    }
    paths
}

// Only for a system-only launch, on the first explicit build operation.
// Read PATH from the user's login environment in their home directory.
// Never send project data or the build command through the shell.
#[cfg(target_os = "macos")]
fn login_paths() -> Option<Vec<PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let shell = env::var_os("SHELL")
        .map(PathBuf::from)
        .unwrap_or_else(|| "/bin/zsh".into());
    if !shell.is_absolute() {
        return None;
    }
    let mut child = Command::new(shell)
        .args(["-lc", r#"exec /usr/bin/printf '\0%s\0' "$PATH""#])
        .current_dir(env::home_dir()?)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .group_spawn()
        .ok()?;
    let pipe = child.inner().stdout.take()?;
    // A startup script can prompt, hang or leave stdout open in a background job.
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        use std::io::BufRead;
        let mut reader = io::BufReader::new(pipe.take(64 * 1024));
        let mut bytes = Vec::new();
        if reader.skip_until(0).is_ok()
            && reader.read_until(0, &mut bytes).is_ok()
            && bytes.pop() == Some(0)
        {
            let _ = tx.send(bytes);
        }
    });
    let result = rx.recv_timeout(Duration::from_secs(3));
    if result.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    let bytes = result.ok()?;
    Some(
        env::split_paths(std::ffi::OsStr::from_bytes(&bytes))
            .filter(|p| p.is_absolute())
            .collect(),
    )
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
            if cmd.get_program() == "plfw" {
                polyfw::explain_missing_cargo(&cmd, &mut diagnostics);
            }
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
    #[cfg(target_os = "macos")]
    #[test]
    fn finder_builds_include_homebrew_rustup_after_inherited_tools() {
        let paths = build_paths(Some("/my tools/bin:/usr/bin:/bin:/usr/sbin:/sbin".as_ref()));
        assert_eq!(paths[0], Path::new("/my tools/bin"));
        assert_eq!(paths[4], Path::new("/sbin"));
        for path in [
            "/opt/homebrew/opt/rustup/bin",
            "/usr/local/opt/rustup/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
        ] {
            assert!(paths.contains(&PathBuf::from(path)));
        }
    }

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
        let start = web_time::Instant::now();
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
