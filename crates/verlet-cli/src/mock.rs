//! The mock targets a command can name: the built-in demos or a TOML profile.

use std::io::Write;
use std::path::Path;

use verlet_core::{Error, MockTarget, TargetId, demo, mock_profile};
use verlet_daemon::Attach;

use super::{Cli, CliError, hardware::Hardware, peripherals::Peripherals};

/// The checked target of a profile, with the text it came from.
fn load(path: &Path) -> Result<(String, MockTarget), CliError> {
    let refuse =
        |code, message: String| CliError::Profile(code, format!("{}: {message}", path.display()));
    let text = mock_profile::read(path).map_err(|e| refuse("io_error", e.to_string()))?;
    let target = mock_profile::target(&text).map_err(|e| refuse(e.code(), e.to_string()))?;
    Ok((text, target))
}

/// The target of a command that keeps its session in this process.
pub(super) fn local(cli: &Cli) -> Result<MockTarget, CliError> {
    match &cli.mock_profile {
        Some(path) => Ok(load(path)?.1),
        None => Ok(demo::target()?),
    }
}

/// What to attach in the shared service. The service gets the text of a
/// profile, never its path, and checks it again.
pub(super) fn shared(cli: &Cli) -> Result<Attach, CliError> {
    let requested = cli.target.as_ref();
    let attach = if let Some(path) = &cli.mock_profile {
        let (text, target) = load(path)?;
        requested
            .is_none_or(|id| *id == target.descriptor().id)
            .then_some(Attach::MockProfile(text))
    } else {
        match requested.map(TargetId::as_str) {
            Some("pi-demo") => Some(Attach::Tuning),
            Some("sim-1") | None => Some(Attach::Demo),
            Some(_) => None,
        }
    };
    attach.ok_or_else(|| Error::UnknownTarget(requested.expect("checked").clone()).into())
}

/// The peripherals that a profile links, beside what its chip offers.
pub(super) fn peripherals(
    path: &Path,
    args: &Peripherals,
    hardware: &Hardware,
    out: &mut impl Write,
) -> Result<(), CliError> {
    if !hardware.is_empty() || args.session.is_some() {
        return Err(CliError::Arguments(
            "--mock-profile cannot be combined with probe options or a session",
        ));
    }
    let session = load(path)?.1.open()?;
    let chip = session.chip().ok_or(CliError::Arguments(
        "this profile names no chip. Add chip to its [target] table",
    ))?;
    args.show(chip, session.stm32().cloned(), out)
}

/// A simulated flash or fault report must stay recognizable when copied.
/// Each one-shot command emits at most one bounded result, even on refusal.
pub(super) fn board_output(cli: &Cli, json: bool, out: &mut impl Write) -> Result<(), CliError> {
    let mut bytes = Vec::new();
    let result = super::dispatch(cli, &mut bytes);
    if !bytes.is_empty() {
        if json {
            let mut row: serde_json::Value =
                serde_json::from_slice(&bytes).map_err(std::io::Error::other)?;
            row["mock"] = true.into();
            writeln!(out, "{row}")?;
        } else {
            writeln!(out, "Mock board · simulation ends with this command")?;
            out.write_all(&bytes)?;
        }
        out.flush()?;
    }
    result
}
