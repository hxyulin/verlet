//! Mock targets described by a TOML profile.
//!
//! [`target`] turns the text of a profile into an ordinary [`MockTarget`]. A
//! profile holds data only. It names no files and opens no device, so an owner
//! can load text that another process sent. Every check runs before the target
//! exists.
//!
//! # Examples
//!
//! ```
//! use verlet_core::{Value, mock_profile};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let board = mock_profile::target(
//!     r#"
//!     [target]
//!     id = "bench"
//!
//!     [[signals]]
//!     id = "encoder.count"
//!     type = "u32"
//!     source = { counter = { period_ms = 10 } }
//!     "#,
//! )?;
//! board.advance_us(25_000)?;
//! let reading = board.open()?.read(&"encoder.count".parse()?)?.value;
//! assert_eq!(reading, Value::U32(2));
//! # Ok(())
//! # }
//! ```

mod source;

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde::Deserialize;

use crate::stm32::Associations;
use crate::{
    Binding, CallError, Capability, CapabilityId, ClockSource, Descriptor, Field, Length, Limits,
    MAX_RATE_HZ, MockHandlers, MockTarget, Operation, Role, ScalarType, Signature, SourceError,
    Value,
};
use source::{Generator, Literal, Spec};

/// Largest accepted profile. It fits one request to the shared service.
pub const MAX_BYTES: usize = 256 * 1024;
/// Most signals and parameters in one profile.
pub const MAX_CAPABILITIES: usize = 1024;
/// Most values in one sample. Each array, record and scalar counts as one.
pub const MAX_VALUES: usize = 4096;
/// Most values in one sample of every signal and parameter together.
pub const MAX_TOTAL_VALUES: usize = 65_536;
/// Longest name, path, unit or reason, in bytes. Records repeat their field
/// names in every array element.
const MAX_TEXT: usize = 128;
const MAX_DEPTH: usize = 8;
/// Longest message in an error, in characters. The parser quotes its input.
const MAX_MESSAGE: usize = 512;

const TYPES: [ScalarType; 9] = [
    ScalarType::Bool,
    ScalarType::U8,
    ScalarType::U16,
    ScalarType::U32,
    ScalarType::U64,
    ScalarType::I8,
    ScalarType::I16,
    ScalarType::I32,
    ScalarType::F32,
];

/// Why a profile was refused. The message names the line or the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileError(String);

impl ProfileError {
    fn new(message: impl AsRef<str>) -> Self {
        let mut text: String = message
            .as_ref()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(MAX_MESSAGE + 1)
            .collect();
        if text.chars().count() > MAX_MESSAGE {
            text.pop();
            text.push('…');
        }
        Self(text)
    }

    /// Stable code that scripts can match on.
    pub fn code(&self) -> &'static str {
        "invalid_profile"
    }
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid mock profile: {}", self.0)
    }
}

impl std::error::Error for ProfileError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    target: Board,
    #[serde(default)]
    signals: Vec<Entry>,
    #[serde(default)]
    parameters: Vec<Entry>,
    /// Metric keys and the signals behind them, by instance.
    #[serde(default)]
    peripherals: BTreeMap<String, BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Board {
    id: String,
    chip: Option<String>,
}

/// A signal, a parameter or a record field. The keys overlap almost entirely,
/// so [`Entry::refuse`] names the ones that do not belong.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Entry {
    id: Option<String>,
    path: Option<String>,
    roles: Option<Vec<String>>,
    operations: Option<Vec<String>>,
    expose: Option<Vec<String>>,
    subscriptions: Option<Vec<Route>>,
    faults: Option<Vec<FaultSpec>>,

    name: Option<String>,

    #[serde(rename = "type")]
    ty: Option<String>,
    record: Option<String>,
    fields: Option<Vec<Entry>>,
    length: Option<usize>,
    unit: Option<String>,

    source: Option<Spec>,
    sources: Option<Vec<Spec>>,
    default: Option<Literal>,
    min: Option<Literal>,
    max: Option<Literal>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    id: String,
    acquisition: String,
    max_rate_hz: Option<u32>,
    clock: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FaultSpec {
    gap: Option<String>,
    fail: Option<String>,
    #[serde(default)]
    at_ms: u64,
    for_ms: Option<u64>,
    every_ms: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Signal,
    Parameter,
}

/// Read the text of a profile without holding more than [`MAX_BYTES`].
///
/// # Errors
/// Returns `FileTooLarge` past the limit, `InvalidData` for text that is not
/// UTF-8, and any failure to open or read the file.
pub fn read(path: &Path) -> io::Result<String> {
    let mut text = String::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    if text.len() > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("a mock profile holds at most {MAX_BYTES} bytes"),
        ));
    }
    Ok(text)
}

/// Build the target that a profile describes, at time zero.
///
/// # Errors
/// Names the line of a syntax error, or the entry that failed a check.
pub fn target(text: &str) -> Result<MockTarget, ProfileError> {
    if text.len() > MAX_BYTES {
        return Err(ProfileError::new(format!("more than {MAX_BYTES} bytes")));
    }
    let file: File = toml::from_str(text).map_err(|e| {
        let line = e.span().map_or(1, |s| {
            let before = text.as_bytes().get(..s.start).unwrap_or_default();
            before.iter().filter(|&&b| b == b'\n').count() + 1
        });
        ProfileError::new(format!("line {line}: {}", e.message()))
    })?;
    file.build().map_err(ProfileError::new)
}

impl File {
    fn build(self) -> Result<MockTarget, String> {
        let id = bounded("target.id", &self.target.id)?;
        let mut target = MockTarget::new(id.parse().map_err(|e| format!("target.id: {e}"))?);
        if self.signals.len() + self.parameters.len() > MAX_CAPABILITIES {
            return Err(format!(
                "more than {MAX_CAPABILITIES} signals and parameters"
            ));
        }
        let mut total = 0;
        for (table, class, entries) in [
            ("signals", Class::Signal, self.signals),
            ("parameters", Class::Parameter, self.parameters),
        ] {
            for (i, entry) in entries.into_iter().enumerate() {
                let Some(id) = &entry.id else {
                    return Err(format!("{table}[{i}] needs an id"));
                };
                let id = bounded(&format!("{table}[{i}].id"), id)?.to_owned();
                total += entry
                    .declare(&id, class, &mut target)
                    .map_err(|e| format!("{id}: {e}"))?;
                if total > MAX_TOTAL_VALUES {
                    return Err(format!("more than {MAX_TOTAL_VALUES} values in total"));
                }
            }
        }
        let Some(chip) = &self.target.chip else {
            return match self.peripherals.keys().next() {
                Some(name) => Err(format!("peripherals.{name} needs target.chip")),
                None => Ok(target),
            };
        };
        let chip = bounded("target.chip", chip)?;
        // Another vendor's chip is fine until peripherals need an STM32 part.
        let stm32 = !self.peripherals.is_empty()
            || chip
                .get(..5)
                .is_some_and(|s| s.eq_ignore_ascii_case("stm32"));
        let parts = stm32.then(|| chip.to_owned()).into_iter().collect();
        let peripherals = self
            .peripherals
            .into_iter()
            .map(|(name, metrics)| (name, metrics.into_iter().collect()))
            .collect();
        target.set_chip(chip, Associations::new(parts, peripherals, vec![]));
        let session = target.open().map_err(|e| e.to_string())?;
        // Firmware metadata degrades to a list of problems. A profile is
        // written by hand, so the same problems stop it here.
        match session.stm32().map(Associations::problems) {
            Some([]) | None => Ok(target),
            Some(problems) => {
                let problems: Vec<_> = problems.iter().map(ToString::to_string).collect();
                Err(format!("peripherals: {}", problems.join(". ")))
            }
        }
    }
}

impl Entry {
    /// Registers one capability and returns the size of a sample.
    fn declare(self, id: &str, class: Class, target: &mut MockTarget) -> Result<usize, String> {
        self.refuse(
            &[("name", self.name.is_some())],
            "belongs to a record field",
        )?;
        if class == Class::Parameter {
            self.refuse(&[("faults", self.faults.is_some())], "belongs to a signal")?;
        }
        let shape = Shape::new(&self, class, 0)?;
        let size = shape.size();
        if size > MAX_VALUES {
            return Err(format!("more than {MAX_VALUES} values in one sample"));
        }
        let descriptor = shape.descriptor();
        let id: CapabilityId = id.parse().map_err(|e: crate::Error| e.to_string())?;

        let declared = match &self.operations {
            Some(names) => operations("operations", names)?,
            None if class == Class::Signal => vec![Operation::Read, Operation::Subscribe],
            None => vec![Operation::Read, Operation::Write],
        };
        let expose = match &self.expose {
            Some(names) => operations("expose", names)?,
            None => declared.clone(),
        };
        let signatures = declared
            .iter()
            .map(|operation| match (operation, class) {
                (Operation::Read, _) => Ok(Signature::Read(descriptor.clone())),
                (Operation::Subscribe, _) => Ok(Signature::Subscribe(descriptor.clone())),
                (Operation::Write, Class::Parameter) => Ok(Signature::Write(descriptor.clone())),
                (Operation::Write, Class::Signal) => {
                    Err("a signal cannot be written. Declare a parameter")
                }
                (Operation::Invoke, _) => Err("a profile has no procedures to invoke"),
            })
            .collect::<Result<_, _>>()?;
        let roles = match &self.roles {
            Some(names) => names
                .iter()
                .map(|name| {
                    bounded("roles", name)?
                        .parse()
                        .map_err(|_| format!("unknown role `{name}`"))
                })
                .collect::<Result<_, _>>()?,
            None if class == Class::Signal => vec![Role::Signal],
            None => vec![Role::Parameter],
        };
        let mut capability = Capability::new(id, roles, signatures);
        if let Some(path) = &self.path {
            capability.path = bounded("path", path)?.to_owned();
        }

        let mut handlers = match class {
            Class::Signal => {
                let faults = self
                    .faults
                    .unwrap_or_default()
                    .into_iter()
                    .map(Fault::new)
                    .collect::<Result<Vec<_>, _>>()?;
                MockHandlers::default().sample(move |us| {
                    match faults.iter().find(|fault| fault.active(us)) {
                        Some(fault) => Err(fault.error.clone()),
                        None => Ok(shape.sample(us, 0)),
                    }
                })
            }
            Class::Parameter => {
                let initial = shape.sample(0, 0);
                if !descriptor.accepts_input(&initial) {
                    return Err("default is outside min and max".into());
                }
                let state = Arc::new(Mutex::new(initial));
                let written = Arc::clone(&state);
                MockHandlers::default()
                    .sample(move |_| Ok(state.lock().expect("parameter lock poisoned").clone()))
                    .write(move |value| {
                        *written
                            .lock()
                            .map_err(|_| CallError::Failed("parameter lock poisoned".into()))? =
                            value;
                        Ok(())
                    })
            }
        };
        if let Some(routes) = &self.subscriptions {
            let routes = routes
                .iter()
                .map(Route::binding)
                .collect::<Result<Vec<_>, _>>()?;
            for route in &routes {
                if route
                    .subscription
                    .is_some_and(|s| s.acquisition == crate::Acquisition::Stream)
                {
                    handlers = handlers.scheduled_stream(route.id.clone());
                }
            }
            handlers = handlers.subscriptions(routes);
        }
        target
            .add_capability(capability, &expose, handlers)
            .map_err(|e| e.to_string())?;
        Ok(size)
    }

    /// Names the first of these keys that is present.
    fn refuse(&self, keys: &[(&str, bool)], reason: &str) -> Result<(), String> {
        match keys.iter().find(|(_, present)| *present) {
            Some((key, _)) => Err(format!("`{key}` {reason}")),
            None => Ok(()),
        }
    }
}

fn operations(key: &str, names: &[String]) -> Result<Vec<Operation>, String> {
    names
        .iter()
        .map(|name| {
            name.parse()
                .map_err(|_| format!("{key}: unknown operation `{name}`"))
        })
        .collect()
}

/// Text that reaches other clients and is copied with every sample.
fn bounded<'a>(what: &str, text: &'a str) -> Result<&'a str, String> {
    if text.trim().is_empty() || text.len() > MAX_TEXT || text.contains(char::is_control) {
        return Err(format!(
            "{what} needs 1 to {MAX_TEXT} bytes of printable text"
        ));
    }
    Ok(text)
}

impl Route {
    fn binding(&self) -> Result<Binding, String> {
        let id = bounded("subscriptions.id", &self.id)?;
        let place = format!("subscription {id}");
        let id = id.parse().map_err(|e| format!("{place}: {e}"))?;
        let rate = self.max_rate_hz.unwrap_or(MAX_RATE_HZ);
        if !(1..=MAX_RATE_HZ).contains(&rate) {
            return Err(format!(
                "{place}: max_rate_hz must be from 1 to {MAX_RATE_HZ}"
            ));
        }
        let clock = match self.clock.as_deref() {
            None => ClockSource::Target,
            Some(name) => name
                .parse()
                .map_err(|_| format!("{place}: clock is host or target"))?,
        };
        match self.acquisition.parse() {
            Ok(crate::Acquisition::Poll) => Ok(Binding::poll(id, rate, clock)),
            Ok(crate::Acquisition::Stream) => Ok(Binding::stream(id, rate, clock)),
            Err(_) => Err(format!("{place}: acquisition is poll or stream")),
        }
    }
}

/// A failure at fixed target times, whoever samples then.
struct Fault {
    error: SourceError,
    at_us: u64,
    for_us: Option<u64>,
    every_us: Option<u64>,
}

impl Fault {
    fn new(spec: FaultSpec) -> Result<Self, String> {
        let error = match (spec.gap, spec.fail) {
            (Some(reason), None) => SourceError::Gap(bounded("faults.gap", &reason)?.to_owned()),
            (None, Some(reason)) => {
                SourceError::Failed(bounded("faults.fail", &reason)?.to_owned())
            }
            _ => return Err("a fault needs either gap or fail".into()),
        };
        if spec.for_ms == Some(0) {
            return Err("faults.for_ms must be positive".into());
        }
        if let Some(every) = spec.every_ms
            && spec.for_ms.is_none_or(|length| length >= every)
        {
            return Err("faults.every_ms needs a shorter for_ms".into());
        }
        let micros = |ms: u64| {
            ms.checked_mul(1000)
                .ok_or("a fault time is out of range".to_owned())
        };
        Ok(Self {
            error,
            at_us: micros(spec.at_ms)?,
            for_us: spec.for_ms.map(micros).transpose()?,
            every_us: spec.every_ms.map(micros).transpose()?,
        })
    }

    fn active(&self, time_us: u64) -> bool {
        let Some(since) = time_us.checked_sub(self.at_us) else {
            return false;
        };
        let since = self.every_us.map_or(since, |every| since % every);
        self.for_us.is_none_or(|length| since < length)
    }
}

/// A checked type together with what produces its values. Arrays stay
/// unexpanded until they are sampled.
struct Shape {
    element: Element,
    length: Option<usize>,
}

enum Element {
    /// One generator for every array element, or one for each.
    Scalar(Descriptor, Vec<Generator>),
    Record(String, Vec<(String, Shape)>),
}

impl Shape {
    fn new(entry: &Entry, class: Class, depth: usize) -> Result<Self, String> {
        if depth >= MAX_DEPTH {
            return Err(format!("records nest deeper than {MAX_DEPTH} levels"));
        }
        if entry.length.is_some_and(|n| !(1..=MAX_VALUES).contains(&n)) {
            return Err(format!("length must be from 1 to {MAX_VALUES}"));
        }
        let element = match (&entry.ty, &entry.record) {
            (Some(ty), None) => {
                entry.refuse(&[("fields", entry.fields.is_some())], "needs `record`")?;
                Self::scalar(entry, scalar_type(ty)?, class)?
            }
            (None, Some(name)) => {
                entry.refuse(
                    &[
                        ("unit", entry.unit.is_some()),
                        ("source", entry.source.is_some()),
                        ("sources", entry.sources.is_some()),
                        ("default", entry.default.is_some()),
                        ("min", entry.min.is_some()),
                        ("max", entry.max.is_some()),
                    ],
                    "belongs to the fields of a record",
                )?;
                let mut fields: Vec<(String, Self)> = Vec::new();
                for (i, field) in entry.fields.iter().flatten().enumerate() {
                    let Some(name) = &field.name else {
                        return Err(format!("fields[{i}] needs a name"));
                    };
                    let name = bounded("field name", name)?;
                    if fields.iter().any(|(known, _)| known == name) {
                        return Err(format!("duplicate field {name}"));
                    }
                    let shape = field
                        .refuse(
                            &[
                                ("id", field.id.is_some()),
                                ("path", field.path.is_some()),
                                ("roles", field.roles.is_some()),
                                ("operations", field.operations.is_some()),
                                ("expose", field.expose.is_some()),
                                ("subscriptions", field.subscriptions.is_some()),
                                ("faults", field.faults.is_some()),
                            ],
                            "applies to a whole signal or parameter",
                        )
                        .and_then(|()| Self::new(field, class, depth + 1))
                        .map_err(|e| format!("field {name}: {e}"))?;
                    fields.push((name.to_owned(), shape));
                }
                if fields.is_empty() {
                    return Err("a record needs fields".into());
                }
                Element::Record(bounded("record", name)?.to_owned(), fields)
            }
            _ => return Err("needs either `type` or `record`".into()),
        };
        Ok(Self {
            element,
            length: entry.length,
        })
    }

    fn scalar(entry: &Entry, ty: ScalarType, class: Class) -> Result<Element, String> {
        let mut descriptor = Descriptor::scalar(ty);
        if let Some(unit) = &entry.unit {
            let unit = bounded("unit", unit)?.parse();
            descriptor = descriptor.with_unit(unit.map_err(|_| "invalid unit".to_owned())?);
        }
        let length = entry.length;
        let each = |given: usize, what: &str| match length {
            Some(n) if n == given => Ok(()),
            Some(n) => Err(format!("{what} lists {given} values for a length of {n}")),
            None => Err(format!("{what} lists values without a `length`")),
        };
        let constants = |literal: &Literal, what: &str| match literal {
            Literal::List(items) => {
                each(items.len(), what)?;
                items.iter().map(|v| Generator::constant(ty, v)).collect()
            }
            one => Ok(vec![Generator::constant(ty, one)?]),
        };
        let generators = match class {
            Class::Signal => {
                entry.refuse(
                    &[
                        ("default", entry.default.is_some()),
                        ("min", entry.min.is_some()),
                        ("max", entry.max.is_some()),
                    ],
                    "belongs to a parameter",
                )?;
                match (&entry.source, &entry.sources) {
                    (Some(Spec::Constant(literal)), None) => constants(literal, "constant")?,
                    (Some(spec), None) => vec![Generator::new(ty, spec)?],
                    (None, Some(specs)) => {
                        each(specs.len(), "sources")?;
                        specs
                            .iter()
                            .map(|spec| Generator::new(ty, spec))
                            .collect::<Result<_, _>>()?
                    }
                    _ => return Err("a signal needs either `source` or `sources`".into()),
                }
            }
            Class::Parameter => {
                entry.refuse(
                    &[
                        ("source", entry.source.is_some()),
                        ("sources", entry.sources.is_some()),
                    ],
                    "belongs to a signal",
                )?;
                if let Some(limits) = limits(entry, ty)? {
                    descriptor = descriptor.with_limits(limits);
                }
                let literal = entry
                    .default
                    .as_ref()
                    .ok_or("a parameter needs a `default`")?;
                constants(literal, "default")?
            }
        };
        Ok(Element::Scalar(descriptor, generators))
    }

    fn descriptor(&self) -> Descriptor {
        let element = match &self.element {
            Element::Scalar(descriptor, _) => descriptor.clone(),
            Element::Record(name, fields) => Descriptor::record(
                name.clone(),
                fields
                    .iter()
                    .map(|(name, shape)| Field::new(name.clone(), shape.descriptor()))
                    .collect(),
            ),
        };
        match self.length {
            Some(n) => Descriptor::array(element, Length::Fixed(n)),
            None => element,
        }
    }

    fn size(&self) -> usize {
        let element = match &self.element {
            Element::Scalar(..) => 1,
            Element::Record(_, fields) => fields
                .iter()
                .fold(1_usize, |sum, (_, shape)| sum.saturating_add(shape.size())),
        };
        self.length
            .map_or(element, |n| n.saturating_mul(element).saturating_add(1))
    }

    fn sample(&self, time_us: u64, stream: u64) -> Value {
        let element = |index: usize, stream| match &self.element {
            Element::Scalar(_, generators) => {
                generators[index % generators.len()].sample(time_us, stream)
            }
            Element::Record(_, fields) => Value::Record(
                fields
                    .iter()
                    .map(|(name, shape)| (name.clone(), shape.sample(time_us, stream)))
                    .collect(),
            ),
        };
        match self.length {
            Some(n) => Value::Array(
                (0..n)
                    .map(|i| element(i, source::hash(stream ^ (i as u64 + 1))))
                    .collect(),
            ),
            None => element(0, stream),
        }
    }
}

fn scalar_type(name: &str) -> Result<ScalarType, String> {
    TYPES
        .into_iter()
        .find(|ty| ty.to_string() == name)
        .ok_or_else(|| {
            let known = TYPES.map(|ty| ty.to_string()).join(", ");
            let hint = if name == "enum" {
                ". Verlet publishes an enum as its integer"
            } else {
                ""
            };
            format!("unknown type `{name}`, expected one of {known}{hint}")
        })
}

/// The schema has input limits for `f32` and `u64` only.
fn limits(entry: &Entry, ty: ScalarType) -> Result<Option<Limits>, String> {
    if entry.min.is_none() && entry.max.is_none() {
        return Ok(None);
    }
    let bound =
        |literal: &Option<Literal>, open: Value| literal.as_ref().map_or(Ok(open), |l| l.value(ty));
    let limits = match ty {
        ScalarType::F32 => match (
            bound(&entry.min, Value::F32(f32::MIN))?,
            bound(&entry.max, Value::F32(f32::MAX))?,
        ) {
            (Value::F32(a), Value::F32(b)) if a <= b => Limits::F32(a, b),
            _ => return Err("min is above max".into()),
        },
        ScalarType::U64 => match (
            bound(&entry.min, Value::U64(0))?,
            bound(&entry.max, Value::U64(u64::MAX))?,
        ) {
            (Value::U64(a), Value::U64(b)) if a <= b => Limits::U64(a, b),
            _ => return Err("min is above max".into()),
        },
        _ => return Err(format!("min and max support f32 and u64, not {ty}")),
    };
    Ok(Some(limits))
}

#[cfg(test)]
mod tests;
