use crate::{Error, Stream};
use verlet_core::{
    Acquisition, Capability, Catalog, ClockSource, Descriptor, Field, GapReason, Length, Limits,
    Sample, ScalarType, Selector, Signature, Source, TargetId, Type, Value, Watch, WatchEvent,
};

mod pb {
    include!(concat!(env!("OUT_DIR"), "/verlet.v1.rs"));
}
pub use pb::{Finish, Frame, frame::Body};
use pb::{
    descriptor::{Length as Size, Limits as Range},
    selector::Step,
    value::Data,
};

const BAD: Error = Error::Invalid("invalid Verlet declaration or value");

fn describe(d: &Descriptor) -> pb::Descriptor {
    let mut out = pb::Descriptor {
        unit: d.unit.as_ref().map(ToString::to_string),
        limits: d.limits.map(|l| match l {
            Limits::F32(low, high) => Range::Floats(pb::FloatRange { low, high }),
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

fn descriptor(d: pb::Descriptor) -> Result<Descriptor, Error> {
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
    Ok(Descriptor {
        ty,
        unit: d.unit.map(|u| u.parse()).transpose().map_err(|_| BAD)?,
        limits: d.limits.map(|r| match r {
            Range::Floats(f) => Limits::F32(f.low, f.high),
            Range::Integers(i) => Limits::U64(i.low, i.high),
        }),
    })
}

pub fn start(target: &TargetId, w: &Watch, origin_json: Option<String>) -> Body {
    Body::Start(Box::new(pb::Declaration {
        target: target.to_string(),
        capability: w.capability().id.to_string(),
        path: w.capability().path.clone(),
        selection: w
            .selection()
            .iter()
            .map(|s| pb::Selector {
                step: Some(match s {
                    Selector::Field(name) => Step::Field(name.clone()),
                    Selector::Index(n) => Step::Index(*n as u64),
                }),
            })
            .collect(),
        binding: w.binding().id.to_string(),
        acquisition: w.acquisition().to_string(),
        clock: w.clock_source().to_string(),
        rate_hz: w.rate_hz(),
        output: Some(describe(w.descriptor())),
        source: w.source().to_string(),
        origin_json,
    }))
}

pub fn stream(d: pb::Declaration) -> Result<Stream, Error> {
    let output = descriptor(d.output.ok_or(BAD)?)?;
    let id: verlet_core::CapabilityId = d.capability.parse().map_err(|_| BAD)?;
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
        selection: d
            .selection
            .into_iter()
            .map(|s| {
                Ok(match s.step.ok_or(BAD)? {
                    Step::Field(name) => Selector::Field(name),
                    Step::Index(n) => Selector::Index(index(n)?),
                })
            })
            .collect::<Result<_, Error>>()?,
        binding: d.binding.parse().map_err(|_| BAD)?,
        acquisition: match d.acquisition.as_str() {
            "poll" => Acquisition::Poll,
            "stream" => Acquisition::Stream,
            _ => return Err(BAD),
        },
        clock: match d.clock.as_str() {
            "host" => ClockSource::Host,
            "target" => ClockSource::Target,
            _ => return Err(BAD),
        },
        source: match d.source.as_str() {
            "mock" => Source::Mock,
            "memory" => Source::Memory,
            _ => return Err(BAD),
        },
        rate_hz: d.rate_hz,
        descriptor: output,
        origin_json: d.origin_json,
        failure: None,
    })
}

fn encode(v: &Value, d: &Descriptor) -> pb::Value {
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

fn decode(v: pb::Value, d: &Descriptor) -> Result<Value, Error> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_out_of_range_samples_and_conflicting_types() {
        let desc = Descriptor::scalar(ScalarType::U8);
        for data in [Data::Unsigned(256), Data::Signed(0), Data::Real(0.0)] {
            let body = Body::Sample(pb::Value { data: Some(data) });
            assert!(event(body, &desc, 0, 0).is_err());
        }
    }
}
