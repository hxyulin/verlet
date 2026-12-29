//! `verlet.v1` declarations, values, frames and journal entries to and from core types.
use crate::{
    BAD, Body, Error, Event, Frame, Note,
    change::{ChangeKind, Checked, Outcome, RecordedWrite},
    pb::{
        self,
        descriptor::{Length as Size, Limits as Range},
        selector::Step,
        value::Data,
    },
};
use verlet_core::{
    Acquisition, BindingId, CallError, Capability, CapabilityId, Catalog, ClockSource, Descriptor,
    Field, GapReason, Length, Limits, Observed, Sample, ScalarType, Selector, Signature, Source,
    TargetId, Type, Value, VariantPolicy, VariantTable, Watch, WatchEvent, WriteEvent,
};

/// Declaration and completion status of one subscription.
#[derive(Clone, Debug)]
pub struct Stream {
    /// Target name at capture.
    pub target: TargetId,
    /// Parent capability ID.
    pub id: CapabilityId,
    /// Parent display path.
    pub path: String,
    /// Selected path within the parent.
    pub selection: Vec<Selector>,
    /// Actual binding, including automatically resolved routes.
    pub binding: BindingId,
    /// Provider.
    pub source: Source,
    /// Poll or stream.
    pub acquisition: Acquisition,
    /// Domain of the original sample timestamps.
    pub clock: ClockSource,
    /// Requested rate.
    pub rate_hz: u32,
    /// Selected output with units and constraints.
    pub descriptor: Descriptor,
    /// Optional firmware or memory metadata.
    pub origin_json: Option<String>,
    /// Recorded terminal failure code and diagnostic.
    pub failure: Option<(String, String)>,
}

/// Encode a descriptor with its unit, limits and member order.
pub fn describe(d: &Descriptor) -> pb::Descriptor {
    let mut out = pb::Descriptor {
        unit: d.unit.as_ref().map(ToString::to_string),
        variants: d.variants.as_ref().map(|table| pb::VariantTable {
            open: Some(table.policy() == VariantPolicy::Open),
            tags: table
                .tags()
                .iter()
                .map(|(tag, name)| pb::Variant {
                    tag: *tag,
                    name: name.clone(),
                })
                .collect(),
        }),
        limits: d.limits.map(|l| match l {
            Limits::F32(low, high) => Range::Floats(pb::FloatRange { low, high }),
            Limits::F32Either(first, second) => Range::Either(pb::FloatPair { first, second }),
            Limits::U64(low, high) => Range::Integers(pb::UnsignedRange { low, high }),
        }),
        ..Default::default()
    };
    out.kind = match &d.ty {
        Type::Scalar(s) => s.to_string(),
        Type::InvocationId => "invocation".into(),
        Type::Record { name, fields } => {
            out.record_name = name.clone();
            out.fields = fields
                .iter()
                .map(|f| pb::Field {
                    name: f.name.clone(),
                    output: Some(describe(&f.value)),
                })
                .collect();
            "record".into()
        }
        Type::Array { element, length } => {
            out.element = Some(Box::new(describe(element)));
            out.length = Some(match length {
                Length::Fixed(n) => Size::Fixed(*n as u64),
                Length::AtMost(n) => Size::AtMost(*n as u64),
            });
            "array".into()
        }
    };
    out
}

fn index(n: u64) -> Result<usize, Error> {
    n.try_into().map_err(|_| BAD)
}

/// Decode a descriptor.
///
/// # Errors
/// Rejects unknown kinds, units and missing members.
pub fn descriptor(d: pb::Descriptor) -> Result<Descriptor, Error> {
    let ty = match d.kind.as_str() {
        "invocation" => Type::InvocationId,
        "array" => Type::Array {
            element: Box::new(descriptor(*d.element.ok_or(BAD)?)?),
            length: match d.length.ok_or(BAD)? {
                Size::Fixed(n) => Length::Fixed(index(n)?),
                Size::AtMost(n) => Length::AtMost(index(n)?),
            },
        },
        "record" => Type::Record {
            name: d.record_name,
            fields: d
                .fields
                .into_iter()
                .map(|f| Ok(Field::new(f.name, descriptor(f.output.ok_or(BAD)?)?)))
                .collect::<Result<_, Error>>()?,
        },
        s => Type::Scalar(match s {
            "u8" => ScalarType::U8,
            "u16" => ScalarType::U16,
            "u32" => ScalarType::U32,
            "u64" => ScalarType::U64,
            "i8" => ScalarType::I8,
            "i16" => ScalarType::I16,
            "i32" => ScalarType::I32,
            "f32" => ScalarType::F32,
            "bool" => ScalarType::Bool,
            _ => return Err(BAD),
        }),
    };
    let variants = d
        .variants
        .map(|table| {
            let Type::Scalar(ty) = ty else {
                return Err(BAD);
            };
            let policy = if table.open.ok_or(BAD)? {
                VariantPolicy::Open
            } else {
                VariantPolicy::Closed
            };
            VariantTable::new(
                ty,
                policy,
                table.tags.into_iter().map(|t| (t.tag, t.name)).collect(),
            )
            .map(std::sync::Arc::new)
            .map_err(|_| BAD)
        })
        .transpose()?;
    Ok(Descriptor {
        ty,
        variants,
        unit: d.unit.map(|u| u.parse()).transpose().map_err(|_| BAD)?,
        limits: d.limits.map(|r| match r {
            Range::Floats(f) => Limits::F32(f.low, f.high),
            Range::Either(pair) => Limits::F32Either(pair.first, pair.second),
            Range::Integers(i) => Limits::U64(i.low, i.high),
        }),
    })
}

/// Encode a field path.
pub fn select(path: &[Selector]) -> Vec<pb::Selector> {
    path.iter()
        .map(|s| pb::Selector {
            step: Some(match s {
                Selector::Field(name) => Step::Field(name.clone()),
                Selector::Index(n) => Step::Index(*n as u64),
            }),
        })
        .collect()
}

/// Decode a field path.
///
/// # Errors
/// Rejects an empty step and an index beyond this platform's range.
pub fn selection(path: Vec<pb::Selector>) -> Result<Vec<Selector>, Error> {
    path.into_iter()
        .map(|s| {
            Ok(match s.step.ok_or(BAD)? {
                Step::Field(name) => Selector::Field(name),
                Step::Index(n) => Selector::Index(index(n)?),
            })
        })
        .collect()
}

/// The declaration that opens a stream.
pub fn start(target: &TargetId, w: &Watch, origin_json: Option<String>) -> Body {
    Body::Start(Box::new(pb::Declaration {
        target: target.to_string(),
        capability: w.capability().id.to_string(),
        path: w.capability().path.clone(),
        selection: select(w.selection()),
        binding: w.binding().id.to_string(),
        acquisition: w.acquisition().to_string(),
        clock: w.clock_source().to_string(),
        rate_hz: w.rate_hz(),
        output: Some(describe(w.descriptor())),
        source: w.source().to_string(),
        origin_json,
    }))
}

/// Decode and validate a stream declaration.
///
/// # Errors
/// Rejects invalid IDs, rates, descriptors and unknown names.
pub fn stream(d: pb::Declaration) -> Result<Stream, Error> {
    let output = descriptor(d.output.ok_or(BAD)?)?;
    let id: CapabilityId = d.capability.parse().map_err(|_| BAD)?;
    let mut cap = Capability::new(
        id.clone(),
        vec![],
        vec![Signature::Subscribe(output.clone())],
    );
    cap.path = d.path.clone();
    Catalog::default().declare(cap).map_err(|_| BAD)?;
    if !(1..=verlet_core::MAX_RATE_HZ).contains(&d.rate_hz) {
        return Err(BAD);
    }
    Ok(Stream {
        target: d.target.parse().map_err(|_| BAD)?,
        id,
        path: d.path,
        selection: selection(d.selection)?,
        binding: d.binding.parse().map_err(|_| BAD)?,
        acquisition: d.acquisition.parse().map_err(|_| BAD)?,
        clock: clock(&d.clock)?,
        source: d.source.parse().map_err(|_| BAD)?,
        rate_hz: d.rate_hz,
        descriptor: output,
        origin_json: d.origin_json,
        failure: None,
    })
}

/// Parse a clock domain name.
///
/// # Errors
/// Rejects any name other than `host` and `target`.
pub fn clock(name: &str) -> Result<ClockSource, Error> {
    name.parse().map_err(|_| BAD)
}

/// Encode a value that its descriptor accepts.
///
/// # Panics
/// Panics if the value does not have the descriptor's shape.
pub fn encode(v: &Value, d: &Descriptor) -> pb::Value {
    let data = match v {
        Value::F32(x) => Data::Real(*x),
        Value::Bool(x) => Data::Boolean(*x),
        Value::U8(x) => Data::Unsigned((*x).into()),
        Value::U16(x) => Data::Unsigned((*x).into()),
        Value::U32(x) => Data::Unsigned((*x).into()),
        Value::U64(x) | Value::InvocationId(x) => Data::Unsigned(*x),
        Value::I8(x) => Data::Signed((*x).into()),
        Value::I16(x) => Data::Signed((*x).into()),
        Value::I32(x) => Data::Signed(*x),
        Value::Array(items) => {
            let Type::Array { element, .. } = &d.ty else {
                unreachable!("validated array")
            };
            Data::Children(pb::Values {
                items: items.iter().map(|v| encode(v, element)).collect(),
            })
        }
        Value::Record(values) => {
            let Type::Record { fields, .. } = &d.ty else {
                unreachable!("validated record")
            };
            Data::Children(pb::Values {
                items: fields
                    .iter()
                    .map(|f| encode(&values[&f.name], &f.value))
                    .collect(),
            })
        }
    };
    pb::Value { data: Some(data) }
}

/// Decode a value at the descriptor's exact widths.
///
/// # Errors
/// Rejects a value outside the descriptor's shape or range.
pub fn decode(v: pb::Value, d: &Descriptor) -> Result<Value, Error> {
    use ScalarType as S;
    Ok(match (&d.ty, v.data.ok_or(BAD)?) {
        (Type::Scalar(S::F32), Data::Real(x)) => Value::F32(x),
        (Type::Scalar(S::Bool), Data::Boolean(x)) => Value::Bool(x),
        (Type::Scalar(S::U8), Data::Unsigned(x)) => Value::U8(x.try_into().map_err(|_| BAD)?),
        (Type::Scalar(S::U16), Data::Unsigned(x)) => Value::U16(x.try_into().map_err(|_| BAD)?),
        (Type::Scalar(S::U32), Data::Unsigned(x)) => Value::U32(x.try_into().map_err(|_| BAD)?),
        (Type::Scalar(S::U64), Data::Unsigned(x)) => Value::U64(x),
        (Type::InvocationId, Data::Unsigned(x)) => Value::InvocationId(x),
        (Type::Scalar(S::I8), Data::Signed(x)) => Value::I8(x.try_into().map_err(|_| BAD)?),
        (Type::Scalar(S::I16), Data::Signed(x)) => Value::I16(x.try_into().map_err(|_| BAD)?),
        (Type::Scalar(S::I32), Data::Signed(x)) => Value::I32(x),
        (Type::Record { fields, .. }, Data::Children(c)) if fields.len() == c.items.len() => {
            Value::Record(
                fields
                    .iter()
                    .zip(c.items)
                    .map(|(f, v)| Ok((f.name.clone(), decode(v, &f.value)?)))
                    .collect::<Result<_, Error>>()?,
            )
        }
        (Type::Array { length, element }, Data::Children(c))
            if c.items.len() <= length.maximum()
                && (!matches!(length, Length::Fixed(_)) || c.items.len() == length.maximum()) =>
        {
            Value::Array(
                c.items
                    .into_iter()
                    .map(|v| decode(v, element))
                    .collect::<Result<_, _>>()?,
            )
        }
        _ => return Err(BAD),
    })
}

/// Encode one sample or gap.
pub fn frame(event: &WatchEvent, d: &Descriptor) -> Frame {
    let (sequence, source_time_us, body) = match event {
        WatchEvent::Sample(s) => (s.sequence, s.time_us, Body::Sample(encode(&s.value, d))),
        WatchEvent::Gap {
            sequence,
            time_us,
            count,
            reason,
        } => {
            let mut gap = pb::Gap {
                count: *count,
                code: reason.code().into(),
                reason: reason.to_string(),
                ..Default::default()
            };
            if let GapReason::ElementAbsent { index, len } = reason {
                gap.index = *index as u64;
                gap.length = *len as u64;
            }
            (*sequence, *time_us, Body::Gap(gap))
        }
    };
    Frame {
        sequence,
        source_time_us,
        body: Some(body),
    }
}

/// Decode one sample or gap.
///
/// # Errors
/// Rejects other frame bodies, empty gaps and unknown gap codes.
pub fn event(body: Body, d: &Descriptor, sequence: u64, time_us: u64) -> Result<WatchEvent, Error> {
    Ok(match body {
        Body::Sample(v) => WatchEvent::Sample(Sample {
            sequence,
            time_us,
            value: decode(v, d)?,
        }),
        Body::Gap(g) if g.count > 0 => WatchEvent::Gap {
            sequence,
            time_us,
            count: g.count,
            reason: match g.code.as_str() {
                "late_poll" => GapReason::LatePoll,
                "buffer_overrun" => GapReason::BufferOverrun,
                "element_absent" => GapReason::ElementAbsent {
                    index: index(g.index)?,
                    len: index(g.length)?,
                },
                "sample_gap" => GapReason::Source(g.reason),
                _ => return Err(BAD),
            },
        },
        _ => return Err(BAD),
    })
}

fn reading(r: &Observed, d: &Descriptor) -> pb::Reading {
    pb::Reading {
        clock: r.clock.to_string(),
        time_us: r.time_us,
        value: Some(encode(&r.value, d)),
    }
}

fn observed(r: pb::Reading, d: &Descriptor) -> Result<Observed, Error> {
    Ok(Observed {
        clock: clock(&r.clock)?,
        time_us: r.time_us,
        value: decode(r.value.ok_or(BAD)?, d)?,
    })
}

/// Encode one journal entry.
pub fn journal(event: &WriteEvent) -> Event {
    let body = match event {
        WriteEvent::Missed { sequence, count } => Note::Missed(pb::MissedWrites {
            sequence: *sequence,
            count: *count,
        }),
        WriteEvent::Write {
            sequence,
            observation: w,
        } => {
            let (outcome, reason) = match &w.reply {
                Ok(()) => ("acknowledged", String::new()),
                Err(CallError::Rejected(reason)) => ("rejected", reason.clone()),
                Err(CallError::Failed(reason)) => ("unknown", reason.clone()),
                Err(CallError::Disconnected) => ("unknown", "target disconnected".into()),
            };
            Note::Write(Box::new(pb::Write {
                sequence: *sequence,
                capability: w.id.to_string(),
                binding: w.binding.to_string(),
                input: Some(describe(&w.descriptor)),
                value: Some(encode(&w.value, &w.descriptor)),
                dispatched_us: w.dispatched_us,
                received_us: w.received_us,
                outcome: outcome.into(),
                reason,
                checked: w.checked.as_ref().map(|c| pb::Checked {
                    output: Some(describe(&c.descriptor)),
                    before: Some(reading(&c.before, &c.descriptor)),
                    readback: match &c.readback {
                        Some(Ok(r)) => Some(reading(r, &c.descriptor)),
                        _ => None,
                    },
                    readback_failure: match &c.readback {
                        Some(Err(e)) => Some(pb::Failure {
                            code: e.code().into(),
                            message: e.to_string(),
                        }),
                        _ => None,
                    },
                }),
            }))
        }
    };
    Event { body: Some(body) }
}

/// The first journal sequence, how many sequences the entry covers and its content.
pub fn change(body: Note) -> Result<(u64, u64, ChangeKind), Error> {
    let w = match body {
        Note::Missed(m) if m.count > 0 => {
            return Ok((m.sequence, m.count, ChangeKind::Missed { count: m.count }));
        }
        Note::Trigger(_) | Note::Missed(_) | Note::Diagnostic(_) | Note::MissedDiagnostics(_) => {
            return Err(BAD);
        }
        Note::Write(w) => *w,
    };
    let input = descriptor(w.input.ok_or(BAD)?)?;
    let value = decode(w.value.ok_or(BAD)?, &input)?;
    let outcome = match (w.outcome.as_str(), w.reason) {
        ("acknowledged", reason) if reason.is_empty() => Outcome::Acknowledged,
        ("rejected", reason) => Outcome::Rejected(reason),
        ("unknown", reason) => Outcome::Unknown(reason),
        _ => return Err(BAD),
    };
    if !input.accepts_input(&value) || w.received_us.is_some_and(|t| t < w.dispatched_us) {
        return Err(BAD);
    }
    let checked = w
        .checked
        .map(|c| {
            let output = descriptor(c.output.ok_or(BAD)?)?;
            if !input.compatible_with(&output) {
                return Err(BAD);
            }
            let before = observed(c.before.ok_or(BAD)?, &output)?;
            let readback = match (c.readback, c.readback_failure) {
                (Some(r), None) => Some(Ok(observed(r, &output)?)),
                (None, Some(f)) if !f.code.is_empty() => Some(Err((f.code, f.message))),
                (None, None) => None,
                _ => return Err(BAD),
            };
            // Only an acknowledged write is read back.
            if readback.is_some() != (outcome == Outcome::Acknowledged) {
                return Err(BAD);
            }
            Ok(Checked {
                descriptor: output,
                before,
                readback,
            })
        })
        .transpose()?;
    let write = RecordedWrite {
        id: w.capability.parse().map_err(|_| BAD)?,
        binding: w.binding.parse().map_err(|_| BAD)?,
        descriptor: input,
        value,
        dispatched_us: w.dispatched_us,
        received_us: w.received_us,
        outcome,
        checked,
    };
    Ok((w.sequence, 1, ChangeKind::Write(Box::new(write))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_policy_or_out_of_range_enum_metadata() {
        let mut d = describe(&Descriptor::scalar(ScalarType::U8));
        d.variants = Some(pb::VariantTable {
            open: None,
            tags: vec![pb::Variant {
                tag: 1,
                name: "Run".to_owned(),
            }],
        });
        assert!(descriptor(d.clone()).is_err());
        let table = d.variants.as_mut().unwrap();
        table.open = Some(false);
        table.tags[0].tag = -1;
        assert!(descriptor(d).is_err());
    }

    #[test]
    fn pair_constraints_survive_the_recording_schema() {
        let sign = Descriptor::scalar(ScalarType::F32).with_limits(Limits::F32Either(-1., 1.));
        assert_eq!(descriptor(describe(&sign)).unwrap(), sign);
    }

    #[test]
    fn rejects_out_of_range_samples_and_conflicting_types() {
        let desc = Descriptor::scalar(ScalarType::U8);
        for data in [Data::Unsigned(256), Data::Signed(0), Data::Real(0.0)] {
            let body = Body::Sample(pb::Value { data: Some(data) });
            assert!(event(body, &desc, 0, 0).is_err());
        }
    }
}
