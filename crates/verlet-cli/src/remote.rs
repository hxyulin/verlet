//! Run one CLI invocation on the probe host. SSH carries the original stdio,
//! including bidirectional MCP traffic. Only the remote CLI opens a session.

use std::env;
use std::ffi::OsString;
use std::io;
use std::process::{Command, ExitCode};

use super::CliError;

pub(super) fn run() -> Result<Option<ExitCode>, CliError> {
    let mut args = env::args_os().skip(1);
    let Some(flag) = args.next() else {
        return Ok(None);
    };
    let host = if flag == "--remote" {
        args.next()
            .and_then(|host| host.into_string().ok())
            .unwrap_or_default()
    } else if let Some(host) = flag.to_str().and_then(|s| s.strip_prefix("--remote=")) {
        host.to_owned()
    } else {
        return Ok(None);
    };
    let args: Vec<_> = args.collect();
    let misplaced = args
        .iter()
        .take_while(|word| *word != "--")
        .filter_map(|word| word.to_str())
        .any(|word| word == "--remote" || word.starts_with("--remote="));
    let mut ssh = ssh(&host, args)?;
    if misplaced {
        return Err(CliError::Arguments("supply --remote only once"));
    }
    launch(&mut ssh)
        .map(Some)
        .map_err(|err| io::Error::new(err.kind(), format!("could not run ssh: {err}")).into())
}

/// An SSH command that runs the Verlet CLI of `host` with these arguments.
pub(super) fn ssh(
    host: &str,
    args: impl IntoIterator<Item = OsString>,
) -> Result<Command, CliError> {
    if host.is_empty()
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-@:%[]".contains(&c))
    {
        return Err(CliError::Arguments("expected an SSH host or user@host"));
    }
    let binary = env::var_os("VERLET_REMOTE_BIN").unwrap_or_else(|| "verlet".into());
    let mut command = String::from("exec");
    for word in std::iter::once(binary).chain(args) {
        let word = word
            .to_str()
            .ok_or(CliError::Arguments("SSH arguments must be UTF-8"))?;
        // OpenSSH sends a single command to the login shell. Quote every
        // word, including the executable, for a POSIX shell.
        command.push_str(" '");
        command.push_str(&word.replace('\'', "'\\''"));
        command.push('\'');
    }

    let mut ssh = Command::new("ssh");
    ssh.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ClearAllForwardings=yes",
        "--",
    ])
    .arg(host)
    .arg(command);
    Ok(ssh)
}

// Replacing the CLI keeps Ctrl-C, termination by an MCP client and the
// process exit status attached to the SSH connection.
#[cfg(unix)]
fn launch(ssh: &mut Command) -> io::Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    Err(ssh.exec())
}

#[cfg(not(unix))]
fn launch(ssh: &mut Command) -> io::Result<ExitCode> {
    let status = ssh.status()?;
    Ok(ExitCode::from(
        status
            .code()
            .and_then(|n| u8::try_from(n).ok())
            .unwrap_or(1),
    ))
}
