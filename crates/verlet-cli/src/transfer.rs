//! Copy firmware to a probe host and recordings back. The CLI on that host
//! does the other half, over the standard streams of one SSH command.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::thread::JoinHandle;

use serde_json::{Value as Json, json};
use sha2::{Digest as _, Sha256};
use verlet_core::elf;
use verlet_core::probe::Health;
use verlet_daemon::{Client, Error as Failure, RecordingState, SessionId, Uuid};

use super::{CliError, remote, service, status};

pub(super) const OPTIONS: &str = "remote accepts no target or probe options";

/// More than one line of facts about a recording needs.
const MAX_HEADER: u64 = 1 << 20;
const CHUNK: usize = 64 * 1024;

#[derive(Debug, clap::Subcommand)]
pub(super) enum Remote {
    /// Copy an ELF file to a probe host and print its path there
    Stage {
        /// SSH host or user@host
        host: String,
        // Not `elf`, which clap would merge with the global `--elf`.
        #[arg(value_name = "ELF")]
        file: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// List the staged ELF files of a probe host
    Staged {
        /// SSH host or user@host
        host: String,
        #[arg(long)]
        json: bool,
    },
    /// Delete staged ELF files by their digest
    Unstage {
        /// SSH host or user@host
        host: String,
        #[arg(required = true, value_name = "SHA256", value_parser = digest)]
        digests: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Copy a finished recording from a probe host, with a manifest beside it
    Fetch {
        /// SSH host or user@host
        host: String,
        /// Recording job ID, or the path of an MCAP file on that host
        #[arg(value_name = "JOB|FILE")]
        source: String,
        /// New local file to create
        #[arg(short, long, value_name = "FILE")]
        output: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

/// The same operations on the probe host. Standard streams carry the files.
#[derive(Debug, clap::Subcommand)]
pub(super) enum Host {
    Receive {
        #[arg(value_parser = digest)]
        digest: String,
        #[arg(long)]
        json: bool,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Remove {
        #[arg(required = true, value_parser = digest)]
        digests: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    Send {
        source: String,
        #[arg(long)]
        json: bool,
    },
}

/// A digest names a file, so accept nothing else.
fn digest(text: &str) -> Result<String, &'static str> {
    if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(text.to_ascii_lowercase())
    } else {
        Err("expected a SHA-256 digest of 64 hexadecimal digits")
    }
}

fn protocol(host: &str) -> CliError {
    CliError::Edit(
        "remote_error",
        format!("unexpected output from {host}. A login script there must print nothing"),
    )
}

/// One command of the CLI on the probe host.
struct Peer<'a> {
    host: &'a str,
    child: Child,
    // Drained beside stdout, so that neither pipe can block the other.
    errors: JoinHandle<Vec<u8>>,
}

impl<'a> Peer<'a> {
    fn start(host: &'a str, args: &[&str], input: Stdio) -> Result<Self, CliError> {
        let (command, rest) = args.split_first().expect("a remote command");
        let words = ["remote-host", command, "--json"].into_iter();
        let words = words.chain(rest.iter().copied());
        let mut child = remote::ssh(host, words.map(OsString::from))?
            .stdin(input)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::new(e.kind(), format!("could not run ssh: {e}")))?;
        let mut stderr = child.stderr.take().expect("piped");
        let errors = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.read_to_end(&mut bytes);
            bytes
        });
        Ok(Self {
            host,
            child,
            errors,
        })
    }

    /// Wait for the command, and report its own error rather than the broken
    /// pipe that follows it.
    fn finish(mut self) -> Result<(), CliError> {
        let status = self.child.wait()?;
        let errors = self.errors.join().unwrap_or_default();
        if status.success() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&errors);
        let last = text.lines().rev().find(|line| !line.trim().is_empty());
        let failure: Option<Json> = last.and_then(|line| serde_json::from_str(line).ok());
        if let Some(failure) = &failure
            && let (Some(code), Some(message)) =
                (failure["code"].as_str(), failure["message"].as_str())
        {
            if code == "invalid_arguments" && message.contains("remote-host") {
                return Err(CliError::Edit(
                    "remote_error",
                    format!("the Verlet CLI on {} is too old. Update it", self.host),
                ));
            }
            let message = format!("{}: {message}", self.host);
            return Err(Failure::new(code, message).into());
        }
        Err(CliError::Edit(
            "remote_error",
            format!(
                "ssh to {} failed: {}",
                self.host,
                last.map_or_else(|| status.to_string(), |line| line.trim().to_owned())
            ),
        ))
    }
}

/// Run a command that answers with one JSON value.
fn ask(host: &str, args: &[&str], input: Option<&[u8]>) -> Result<Json, CliError> {
    let stdin = input.map_or_else(Stdio::null, |_| Stdio::piped());
    let mut peer = Peer::start(host, args, stdin)?;
    // The other side reads everything before it answers.
    let sent = input.map_or(Ok(()), |bytes| {
        let mut stdin = peer.child.stdin.take().expect("piped");
        stdin.write_all(bytes)
    });
    let mut answer = Vec::new();
    let stdout = peer.child.stdout.take().expect("piped");
    let read = stdout.take(MAX_HEADER).read_to_end(&mut answer);
    peer.finish()?;
    sent?;
    read?;
    serde_json::from_slice(&answer).map_err(|_| protocol(host))
}

impl Remote {
    pub(super) fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        match self {
            Self::Stage { host, file, json } => {
                let bytes = elf::read_image(file)?;
                if !bytes.starts_with(b"\x7fELF") {
                    return Err(CliError::Edit(
                        "invalid_image",
                        format!("{} is not an ELF file", file.display()),
                    ));
                }
                let digest = elf::image_digest(&bytes);
                let mut row = ask(host, &["receive", &digest], Some(&bytes))?;
                if row["sha256"] != digest || !row["file"].is_string() {
                    return Err(protocol(host));
                }
                if *json {
                    row["host"] = json!(host);
                    writeln!(out, "{row}")?;
                } else {
                    writeln!(out, "{}", row["file"].as_str().expect("checked"))?;
                }
            }
            Self::Staged { host, json } => {
                let rows = ask(host, &["list"], None)?;
                if *json {
                    writeln!(out, "{rows}")?;
                } else {
                    for row in rows.as_array().ok_or_else(|| protocol(host))? {
                        let (Some(file), Some(bytes)) =
                            (row["file"].as_str(), row["bytes"].as_u64())
                        else {
                            return Err(protocol(host));
                        };
                        writeln!(out, "{file}  {bytes} bytes")?;
                    }
                }
            }
            Self::Unstage {
                host,
                digests,
                json,
            } => {
                let mut args = vec!["remove"];
                args.extend(digests.iter().map(String::as_str));
                let rows = ask(host, &args, None)?;
                if *json {
                    writeln!(out, "{rows}")?;
                } else {
                    writeln!(out, "Deleted {} staged files on {host}", digests.len())?;
                }
            }
            Self::Fetch {
                host,
                source,
                output,
                json,
            } => {
                let manifest = fetch(host, source, output)?;
                if *json {
                    writeln!(out, "{manifest}")?;
                } else {
                    write!(out, "{}  {} bytes", output.display(), manifest["bytes"])?;
                    let recording = &manifest["recording"];
                    if let (Some(state), Some(samples), Some(missing)) = (
                        recording["state"].as_str(),
                        recording["samples"].as_str(),
                        recording["missing"].as_str(),
                    ) {
                        write!(out, " · {state} · {samples} samples · {missing} missing")?;
                    }
                    writeln!(out)?;
                }
            }
        }
        Ok(())
    }
}

fn exists(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} already exists", path.display()),
    )
}

/// A temporary file in the directory of its final name. It vanishes unless it
/// is complete.
fn beside(path: &Path) -> io::Result<tempfile::NamedTempFile> {
    let directory = path.parent().filter(|p| !p.as_os_str().is_empty());
    tempfile::NamedTempFile::new_in(directory.unwrap_or(Path::new(".")))
}

fn keep(file: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    file.as_file().sync_all()?;
    file.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == io::ErrorKind::AlreadyExists {
            exists(path)
        } else {
            e.error
        }
    })?;
    Ok(())
}

fn fetch(host: &str, source: &str, output: &Path) -> Result<Json, CliError> {
    let mut manifest_path = output.as_os_str().to_owned();
    manifest_path.push(".json");
    let manifest_path = PathBuf::from(manifest_path);
    for path in [output, &manifest_path] {
        if path.try_exists()? {
            return Err(exists(path).into());
        }
    }
    let mut file = beside(output)?;
    let mut peer = Peer::start(host, &["send", "--", source], Stdio::null())?;
    let mut stream = BufReader::new(peer.child.stdout.take().expect("piped"));
    let mut header = Vec::new();
    let received = (&mut stream)
        .take(MAX_HEADER)
        .read_until(b'\n', &mut header)
        .and_then(|_| hash_copy(&mut stream, file.as_file_mut()));
    // A local failure must not leave the other side blocked on a full pipe.
    drop(stream);
    if let Err(error) = received {
        let _ = peer.child.kill();
        let _ = peer.finish();
        return Err(error.into());
    }
    peer.finish()?;
    let (bytes, digest) = received?;
    let mut manifest: Json = serde_json::from_slice(&header).map_err(|_| protocol(host))?;
    if !manifest.is_object() {
        return Err(protocol(host));
    }
    if manifest["bytes"] != bytes || manifest["sha256"] != digest {
        return Err(CliError::Edit(
            "transfer_mismatch",
            format!("the copy from {host} differs from the original. Nothing was saved"),
        ));
    }
    manifest["host"] = json!(host);
    manifest["file"] = json!(std::path::absolute(output)?.to_string_lossy());
    manifest["manifest"] = json!(std::path::absolute(&manifest_path)?.to_string_lossy());
    let mut note = beside(&manifest_path)?;
    writeln!(note, "{manifest:#}")?;
    keep(file, output)?;
    keep(note, &manifest_path)?;
    Ok(manifest)
}

fn hash_copy(from: &mut impl Read, to: &mut impl Write) -> io::Result<(u64, String)> {
    let mut hash = Sha256::new();
    let mut total = 0;
    let mut chunk = vec![0; CHUNK];
    loop {
        let n = match from.read(&mut chunk) {
            Ok(0) => return Ok((total, elf::hex(&hash.finalize()))),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hash.update(&chunk[..n]);
        to.write_all(&chunk[..n])?;
        total += n as u64;
    }
}

/// The staged files of this user. Verlet writes nothing else there.
fn directory() -> io::Result<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Verlet"));
    #[cfg(not(windows))]
    let base = std::env::home_dir().map(|home| home.join(".local/state/verlet"));
    base.map(|base| base.join("staged"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home directory"))
}

fn staged(digest: &str) -> io::Result<PathBuf> {
    Ok(directory()?.join(format!("{digest}.elf")))
}

fn row(digest: &str, path: &Path, bytes: u64) -> Json {
    json!({"file": path.to_string_lossy(), "sha256": digest, "bytes": bytes})
}

impl Host {
    pub(super) fn run(&self, out: &mut impl Write) -> Result<(), CliError> {
        match self {
            Self::Receive { digest, .. } => {
                let bytes = elf::read_image_from(io::stdin().lock())?;
                if elf::image_digest(&bytes) != *digest {
                    return Err(CliError::Edit(
                        "transfer_mismatch",
                        "the file did not arrive complete. Nothing was saved".into(),
                    ));
                }
                let path = staged(digest)?;
                std::fs::create_dir_all(directory()?)?;
                let mut file = beside(&path)?;
                file.write_all(&bytes)?;
                file.as_file().sync_all()?;
                // The name fixes the content, so this can only repair a copy.
                file.persist(&path).map_err(|e| e.error)?;
                writeln!(out, "{}", row(digest, &path, bytes.len() as u64))?;
            }
            Self::List { .. } => {
                let mut rows = Vec::new();
                let entries = match std::fs::read_dir(directory()?) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    entries => Some(entries?),
                };
                for entry in entries.into_iter().flatten() {
                    let entry = entry?;
                    let name = entry.file_name();
                    let name = name.to_str().and_then(|name| name.strip_suffix(".elf"));
                    if let Some(digest) = name.and_then(|name| digest(name).ok()) {
                        rows.push(row(&digest, &entry.path(), entry.metadata()?.len()));
                    }
                }
                writeln!(out, "{}", json!(rows))?;
            }
            Self::Remove { digests, .. } => {
                let mut paths = Vec::new();
                for digest in digests {
                    let path = staged(digest)?;
                    if !path.try_exists()? {
                        return Err(CliError::Edit(
                            "not_staged",
                            format!("{digest} is not staged. Nothing was deleted"),
                        ));
                    }
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                for path in &paths {
                    std::fs::remove_file(path)?;
                }
                let files: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
                writeln!(out, "{}", json!({"deleted": files}))?;
            }
            Self::Send { source, .. } => send(source, out)?,
        }
        Ok(())
    }
}

fn send(source: &str, out: &mut impl Write) -> Result<(), CliError> {
    let mut header = json!({"recording": null, "origin": null});
    let path = if let Ok(job) = source.parse::<Uuid>() {
        let client = service::running()?.ok_or_else(|| status::unknown(job))?;
        let (recording, facts) = status::find(&client, job)?;
        if recording.job.state == RecordingState::Running {
            return Err(CliError::Edit(
                "recording_active",
                format!("recording {job} still runs. Stop it or wait for its end"),
            ));
        }
        header["recording"] = facts;
        header["origin"] = origin(&client, recording.session);
        recording.job.file
    } else {
        source.to_owned()
    };
    let mut file = File::open(&path)
        .map_err(|e| io::Error::new(e.kind(), format!("cannot open {path}: {e}")))?;
    verlet_recording::summary::check_finalized(&mut file)?;
    let (bytes, digest) = hash_copy(&mut file, &mut io::sink())?;
    file.rewind()?;
    header["remote_file"] = json!(path);
    header["bytes"] = json!(bytes);
    header["sha256"] = json!(digest);
    writeln!(out, "{header}")?;
    io::copy(&mut file.take(bytes), out)?;
    out.flush()?;
    Ok(())
}

/// Which board and firmware the session of a recording has. `None` once the
/// session has ended. A fact that cannot be read is absent, never guessed.
fn origin(client: &Client, id: SessionId) -> Json {
    let Ok(session) = client.open(id) else {
        return Json::Null;
    };
    let target = session.target();
    let mut facts = json!({
        "target": target.id.as_str(),
        "device": target.connection.device.to_string(),
        "probe": null,
        "chip": null,
        "board_id": null,
        "build_id": null,
    });
    if let Ok(Some(board)) = session.board() {
        facts["probe"] = json!(board.probe());
        facts["chip"] = json!(board.chip());
        match board.identify() {
            Ok(id) => facts["board_id"] = json!(id.to_string()),
            Err(e) => facts["board_error"] = json!(e.code()),
        }
    }
    if let Ok(status) = session.status() {
        let build = match (&status.firmware, &status.link) {
            // Any other state can hold the identity of an earlier build.
            (Some(firmware), _) if firmware.health == Health::Matched => {
                firmware.observed.map(|seen| seen.build_id)
            }
            (None, Some(link)) => Some(link.info.build_id),
            _ => None,
        };
        let build = build.filter(|id| *id != [0; 20]);
        facts["build_id"] = json!(build.map(|id| elf::hex(&id)));
    }
    facts
}
