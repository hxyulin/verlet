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
                .is_some_and(|usage| usage.to_string().contains("verlet recordings")) =>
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
