//! Session operations. Resolve typed input before sending any mutation.
use std::{io::Write, sync::atomic::Ordering, time::Duration};

use super::{CliError, INTERRUPTED, output, service};
use serde_json::{Value as Json, json};
use verlet_core::{Availability, Binding, CapabilityId, Descriptor, Error, Operation, Type, Value};
use verlet_daemon::{CheckedWrite, Session, SessionId};

fn input<'a>(
    session: &'a Session,
    id: &CapabilityId,
    op: Operation,
) -> Result<(&'a Descriptor, &'a Binding), CliError> {
    let (cap, bindings) = session
        .discovery()
        .find(|(c, _)| &c.id == id)
        .ok_or_else(|| Error::UnknownCapability(id.clone()))?;
    let descriptor = cap
        .signature(op)
        .and_then(|s| s.input())
        .ok_or_else(|| Error::UnsupportedOperation(id.clone(), op))?;
    let binding = bindings
        .iter()
        .find(|b| b.operation == op)
        .ok_or_else(|| Error::UnsupportedOperation(id.clone(), op))?;
    if binding.status != Availability::Available {
        return Err(Error::Unavailable(id.clone(), op, binding.status.clone()).into());
    }
    Ok((descriptor, binding))
}

fn parse(text: &str, d: &Descriptor) -> Result<Value, CliError> {
    fn decode(v: &Json, d: &Descriptor) -> Option<Value> {
        match &d.ty {
            Type::Scalar(s) => match v {
                Json::Number(n) => s.parse_input(&n.to_string()),
                Json::Bool(b) => s.parse_input(&b.to_string()),
                Json::String(n) if *s == verlet_core::ScalarType::U64 => s.parse_input(n),
                _ => None,
            },
            Type::InvocationId => Some(Value::InvocationId(v.as_str()?.parse().ok()?)),
            Type::Record { fields, .. } => {
                let obj = v.as_object()?;
                if fields.len() != obj.len() {
                    return None;
                }
                Some(Value::Record(
                    fields
                        .iter()
                        .map(|f| Some((f.name.clone(), decode(obj.get(&f.name)?, &f.value)?)))
                        .collect::<Option<_>>()?,
                ))
            }
            Type::Array { element, .. } => Some(Value::Array(
                v.as_array()?
                    .iter()
                    .map(|v| decode(v, element))
                    .collect::<Option<_>>()?,
            )),
        }
    }
    let value = match d.ty {
        Type::Scalar(s) => s.parse_input(text),
        Type::InvocationId => text.parse().ok().map(Value::InvocationId),
        _ => serde_json::from_str(text).ok().and_then(|v| decode(&v, d)),
    };
    value.filter(|v| d.accepts(v)).ok_or(CliError::Arguments(
        "expected a finite scalar or complete JSON value matching the declared type",
    ))
}

pub(super) fn write(
    session: SessionId,
    id: &CapabilityId,
    expect: &str,
    value: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let s = service::open(session)?;
    let (desc, binding) = input(&s, id, Operation::Write)?;
    let expected = parse(expect, desc)?;
    let value = parse(value, desc)?;
    if !desc.accepts_input(&value) {
        return Err(CliError::Arguments(
            "replacement violates the declared parameter limits",
        ));
    }
    if INTERRUPTED.load(Ordering::Relaxed) {
        return Err(Error::WriteCancelled(id.clone()).into());
    }
    let outcome = s.write_checked(id, &expected, value.clone())?;
    let status = write_status(id, &value, outcome, true)?;
    if json {
        writeln!(
            out,
            "{}",
            json!({"session":session.to_string(),"id":id.as_str(),"binding":binding.id.as_str(),"status":status,"value":output::value_json(&value)})
        )?;
    } else {
        writeln!(out, "{id} = {value} · {status}")?;
    }
    Ok(())
}

pub(super) fn write_status(
    id: &CapabilityId,
    value: &Value,
    outcome: CheckedWrite,
    parameter: bool,
) -> Result<&'static str, CliError> {
    let (conflict, mismatch, unverified) = if parameter {
        (
            "parameter_conflict",
            "parameter_mismatch",
            "parameter_unverified",
        )
    } else {
        ("ram_conflict", "ram_mismatch", "ram_unverified")
    };
    match outcome {
        CheckedWrite::Conflict(actual) => Err(CliError::Edit(
            conflict,
            format!("{id} is now {actual}. Nothing written"),
        )),
        CheckedWrite::Unchanged => Ok("unchanged"),
        CheckedWrite::Applied { readback: Ok(v) } if v.identical(value) => Ok("verified"),
        CheckedWrite::Applied { readback: Ok(v) } => Err(CliError::Edit(
            mismatch,
            format!("Wrote {id}, read back {v}. Read again before retrying"),
        )),
        CheckedWrite::Applied { readback: Err(e) } => Err(CliError::Edit(
            unverified,
            format!("Wrote {id} but could not verify it. Read again before retrying. {e}"),
        )),
    }
}

pub(super) fn invoke(
    session: SessionId,
    id: &CapabilityId,
    text: &str,
    json: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let s = service::open(session)?;
    let (desc, binding) = input(&s, id, Operation::Invoke)?;
    let result = s.invoke(id, parse(text, desc)?)?;
    if json {
        writeln!(
            out,
            "{}",
            json!({"session":session.to_string(),"id":id.as_str(),"binding":binding.id.as_str(),"result":output::value_json(&result)})
        )?;
    } else {
        writeln!(out, "{id} → {result}")?;
    }
    Ok(())
}

pub(super) fn journal(
    session: SessionId,
    count: Option<u64>,
    jsonl: bool,
    out: &mut impl Write,
) -> Result<(), CliError> {
    let mut reader = service::open(session)?.write_journal()?;
    super::install_interrupt_handler()?;
    if jsonl {
        writeln!(
            out,
            "{}",
            json!({"kind":"journal","session":session.to_string()})
        )?;
    } else {
        writeln!(out, "Following writes on {session}")?;
    }
    out.flush()?;
    let mut received = 0;
    while !INTERRUPTED.load(Ordering::Relaxed) && count.is_none_or(|n| received < n) {
        let Some(entry) = reader.poll()? else {
            std::thread::sleep(Duration::from_millis(40));
            continue;
        };
        if jsonl {
            writeln!(out, "{}", output::journal_json(entry.sequence, &entry.kind))?;
        } else {
            output::write_journal(out, &entry.kind)?;
        }
        out.flush()?;
        received += 1;
    }
    Ok(())
}
