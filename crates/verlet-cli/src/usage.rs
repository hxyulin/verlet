use clap::error::{ContextKind, ContextValue, ErrorKind};

pub(super) fn suggest(error: clap::Error) -> clap::Error {
    let command = match error.kind() {
        ErrorKind::InvalidSubcommand => error.get(ContextKind::InvalidSubcommand),
        ErrorKind::UnknownArgument => error.get(ContextKind::InvalidArg),
        _ => return error,
    };
    let Some(ContextValue::String(name)) = command else {
        return error;
    };
    let replacement = match name.as_str() {
        "list" => "doctor --json",
        "signals" => "capabilities --session ID",
        "jobs" => "recordings --session ID",
        "flash" => "board flash",
        "stop"
            if error
                .get(ContextKind::Usage)
                .is_some_and(|usage| usage.to_string().contains(" recordings ")) =>
        {
            "recordings --session ID --stop JOB"
        }
        _ => return error,
    };
    clap::Error::raw(
        error.kind(),
        format!("unexpected '{name}'. Try 'verlet {replacement}'\n"),
    )
}

use super::{Capability, CapabilityId, CliError, Command};

impl Command {
    /// Whether a long capability listing keeps every entry. A search already
    /// narrows it, and `--check` refers to its rows.
    pub(super) fn lists_all(&self) -> bool {
        !matches!(
            self,
            Self::Capabilities {
                search: None,
                all: false,
                check: false,
                ..
            }
        )
    }

    pub(super) fn matches_search(&self, cap: &Capability) -> bool {
        let Self::Capabilities {
            search: Some(text), ..
        } = self
        else {
            return true;
        };
        let needle = text.to_lowercase();
        cap.id.as_str().to_lowercase().contains(&needle)
            || cap.path.to_lowercase().contains(&needle)
    }
}

pub(super) fn validate<'a>(
    first: &CapabilityId,
    rest: &[CapabilityId],
    catalog: impl Iterator<Item = &'a CapabilityId>,
) -> Result<(), CliError> {
    if rest.is_empty() {
        return Ok(());
    }
    let catalog: std::collections::BTreeSet<_> = catalog.map(CapabilityId::as_str).collect();
    let mut errors = Vec::new();
    for id in std::iter::once(first).chain(rest) {
        if catalog.contains(id.as_str()) {
            continue;
        }
        let mut close = catalog
            .iter()
            .filter_map(|&name| {
                let distance = strsim::levenshtein(id.as_str(), name);
                (distance <= 2.max(id.as_str().len() / 3)).then_some((distance, name))
            })
            .collect::<Vec<_>>();
        close.sort_unstable();
        let mut message = id.to_string();
        if !close.is_empty() {
            let names = close
                .iter()
                .take(3)
                .map(|(_, name)| *name)
                .collect::<Vec<_>>();
            message.push_str(&format!(" (try {})", names.join(", ")));
        }
        errors.push(message);
    }
    if errors.is_empty() {
        return Ok(());
    }
    Err(CliError::UnknownIds(format!(
        "Unknown capabilities: {}. Check verlet capabilities",
        errors.join("; ")
    )))
}
