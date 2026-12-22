//! Which signals of a build report on which STM32 peripheral.
//!
//! The firmware states these associations and the host checks them. They are
//! names only. An association grants no operation and holds no address, and
//! whatever fails a check becomes a [`Problem`] while the signals stay usable.

use std::collections::HashSet;
use std::fmt;

use crate::{Capability, CapabilityId, Operation, ScalarType, Type};

const MAX_INSTANCES: usize = 256;
const MAX_METRICS: usize = 64;
const MAX_PROBLEMS: usize = 64;
/// Longest resource name or message kept from an image, in characters.
const MAX_TEXT: usize = 256;

/// What an associated signal reports. The first three exist on a USART.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MetricKey {
    /// Overruns that the driver returned.
    RxOverrun,
    /// Framing errors that the driver returned.
    RxFraming,
    /// Noise errors that the driver returned.
    RxNoise,
    /// A key this host has no meaning for, in its original spelling.
    Custom(String),
}

impl MetricKey {
    /// The meaning of a key depends on the kind of its peripheral.
    fn new(instance: &str, key: &str) -> Self {
        let kind = instance.trim_end_matches(|c: char| c.is_ascii_digit());
        match key {
            _ if !matches!(kind, "USART" | "UART" | "LPUART") => Self::Custom(key.into()),
            "rx_overrun" => Self::RxOverrun,
            "rx_framing" => Self::RxFraming,
            "rx_noise" => Self::RxNoise,
            _ => Self::Custom(key.into()),
        }
    }

    /// The spelling in the firmware declaration.
    pub fn as_str(&self) -> &str {
        match self {
            Self::RxOverrun => "rx_overrun",
            Self::RxFraming => "rx_framing",
            Self::RxNoise => "rx_noise",
            Self::Custom(key) => key,
        }
    }

    /// A name for display. A custom key keeps its spelling.
    pub fn label(&self) -> &str {
        match self {
            // A driver reports a full DMA ring the same way as the USART flag.
            Self::RxOverrun => "Driver overrun reports",
            Self::RxFraming => "Framing errors",
            Self::RxNoise => "Noise errors",
            Self::Custom(key) => key,
        }
    }
}

/// One signal associated with an instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Metric {
    pub key: MetricKey,
    /// Reads and subscriptions go through this ID like any other.
    pub signal: CapabilityId,
}

/// A peripheral that this build declares, such as `USART1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub name: String,
    pub metrics: Vec<Metric>,
}

/// Why part of the metadata was set aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProblemKind {
    /// A record or name this host cannot read.
    Malformed,
    /// A record of a version this host does not know.
    UnsupportedVersion,
    /// Instances without a chip record.
    MissingPart,
    /// More than one chip record.
    ConflictingParts,
    /// The selected chip is not the one the build names.
    PartMismatch,
    DuplicateInstance,
    DuplicateMetric,
    /// The part has no such instance.
    UnknownInstance,
    /// The metric names a signal that is not in the catalog.
    UnknownCapability,
    /// The signal does not have the type that the key needs.
    WrongType,
    /// The image has no valid signal catalog to check against.
    InvalidCatalog,
}

wire_names!(ProblemKind,
    Malformed => "malformed_association",
    UnsupportedVersion => "unsupported_version",
    MissingPart => "missing_part",
    ConflictingParts => "conflicting_parts",
    PartMismatch => "part_mismatch",
    DuplicateInstance => "duplicate_instance",
    DuplicateMetric => "duplicate_metric",
    UnknownInstance => "unknown_instance",
    UnknownCapability => "unknown_capability",
    WrongType => "wrong_type",
    InvalidCatalog => "invalid_catalog",
);

/// One rejected piece of metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Problem {
    pub kind: ProblemKind,
    /// What the problem is about, such as `USART1.rx_noise`.
    pub resource: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.resource, self.message)
    }
}

/// The peripheral declarations of one firmware image that passed every check
/// made so far, and the problems of those that did not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Associations {
    part: Option<String>,
    instances: Vec<Instance>,
    problems: Vec<Problem>,
}

fn part_name(name: &str) -> bool {
    (11..=24).contains(&name.len())
        && name.starts_with("STM32")
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn instance_name(name: &str) -> bool {
    name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

fn metric_key(key: &str) -> bool {
    key.len() <= 64
        && key.starts_with(|c: char| c.is_ascii_lowercase())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Names from an image reach terminals and other clients.
fn text(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

/// Names that occur more than once.
fn repeated<'a>(names: impl Iterator<Item = &'a str>) -> HashSet<&'a str> {
    let mut seen = HashSet::new();
    names.filter(|name| !seen.insert(*name)).collect()
}

impl Associations {
    /// Checks the names in a set of declarations. Conflicting records are all
    /// set aside, since neither is known to be the right one.
    pub fn new(
        parts: Vec<String>,
        instances: Vec<(String, Vec<(String, String)>)>,
        problems: Vec<Problem>,
    ) -> Self {
        let mut this = Self::default();
        for p in problems {
            this.problem(p.kind, &p.resource, p.message);
        }
        match parts.as_slice() {
            [part] if part_name(part) => this.part = Some(part.clone()),
            [part] => this.problem(ProblemKind::Malformed, part, "not an STM32 part name"),
            [] => {}
            _ => this.problem(
                ProblemKind::ConflictingParts,
                &parts.join(", "),
                "the image needs exactly one chip record",
            ),
        }
        if this.part.is_none() {
            if parts.is_empty() && !instances.is_empty() {
                this.problem(
                    ProblemKind::MissingPart,
                    &instances[0].0,
                    "peripherals need one stm32::chip! declaration",
                );
            }
            return this;
        }
        if instances.len() > MAX_INSTANCES {
            this.problem(
                ProblemKind::Malformed,
                "peripherals",
                format!("more than {MAX_INSTANCES} instances"),
            );
            return this;
        }
        let twice = repeated(instances.iter().map(|(name, _)| name.as_str()));
        let mut reported = HashSet::new();
        for (name, metrics) in &instances {
            if !instance_name(name) {
                this.problem(ProblemKind::Malformed, name, "not a peripheral name");
            } else if twice.contains(name.as_str()) {
                if reported.insert(name) {
                    this.problem(ProblemKind::DuplicateInstance, name, "declared twice");
                }
            } else if metrics.len() > MAX_METRICS {
                this.problem(
                    ProblemKind::Malformed,
                    name,
                    format!("more than {MAX_METRICS} metrics"),
                );
            } else {
                let metrics = this.metrics(name, metrics);
                this.instances.push(Instance {
                    name: name.clone(),
                    metrics,
                });
            }
        }
        this.instances.sort_by(|a, b| natural(&a.name, &b.name));
        this
    }

    fn metrics(&mut self, instance: &str, rows: &[(String, String)]) -> Vec<Metric> {
        let twice = repeated(rows.iter().map(|(key, _)| key.as_str()));
        let mut reported = HashSet::new();
        let mut metrics = Vec::new();
        for (key, id) in rows {
            let resource = format!("{instance}.{key}");
            if !metric_key(key) {
                self.problem(ProblemKind::Malformed, &resource, "not a metric key");
            } else if twice.contains(key.as_str()) {
                if reported.insert(key) {
                    self.problem(ProblemKind::DuplicateMetric, &resource, "listed twice");
                }
            } else if let Ok(signal) = id.parse() {
                metrics.push(Metric {
                    key: MetricKey::new(instance, key),
                    signal,
                });
            } else {
                self.problem(ProblemKind::Malformed, &resource, "not a capability ID");
            }
        }
        metrics
    }

    fn problem(&mut self, kind: ProblemKind, resource: &str, message: impl Into<String>) {
        let problem = Problem {
            kind,
            resource: text(resource),
            message: text(&message.into()),
        };
        // A check can run again on its own result.
        if self.problems.len() < MAX_PROBLEMS && !self.problems.contains(&problem) {
            self.problems.push(problem);
        }
    }

    /// Keeps the metrics whose signal is in this catalog with a fitting type.
    #[must_use]
    pub fn check_signals<'a>(
        mut self,
        capability: impl Fn(&CapabilityId) -> Option<&'a Capability>,
    ) -> Self {
        let mut instances = std::mem::take(&mut self.instances);
        for instance in &mut instances {
            instance.metrics.retain(|metric| {
                let problem = match capability(&metric.signal) {
                    None => (
                        ProblemKind::UnknownCapability,
                        format!("no signal {}", metric.signal),
                    ),
                    Some(cap) if !fits(&metric.key, cap) => (
                        ProblemKind::WrongType,
                        format!("{} is not a readable u32", metric.signal),
                    ),
                    Some(_) => return true,
                };
                let resource = format!("{}.{}", instance.name, metric.key.as_str());
                self.problem(problem.0, &resource, problem.1);
                false
            });
        }
        self.instances = instances;
        self
    }

    /// Sets every association aside if the session is on another chip.
    #[must_use]
    pub fn check_chip(mut self, chip: &str) -> Self {
        if let Some(part) = &self.part
            && !part.eq_ignore_ascii_case(chip)
        {
            let part = part.clone();
            self.instances.clear();
            self.problem(
                ProblemKind::PartMismatch,
                &part,
                format!("the firmware is built for this part, not {chip}"),
            );
        }
        self
    }

    /// Keeps the instances that a description of the part lists. Without a
    /// description the instances stay unchecked.
    #[must_use]
    pub fn check_instances(mut self, exists: impl Fn(&str) -> bool) -> Self {
        let part = self.part.clone().unwrap_or_default();
        let (known, unknown) = std::mem::take(&mut self.instances)
            .into_iter()
            .partition(|i| exists(&i.name));
        self.instances = known;
        let unknown: Vec<Instance> = unknown;
        for i in unknown {
            self.problem(
                ProblemKind::UnknownInstance,
                &i.name,
                format!("{part} has no such peripheral"),
            );
        }
        self
    }

    #[cfg(feature = "elf")]
    pub(crate) fn reject(mut self, kind: ProblemKind, resource: &str, message: String) -> Self {
        self.instances.clear();
        self.problem(kind, resource, message);
        self
    }

    /// Neither declarations nor problems. Most images have no STM32 metadata.
    pub fn is_empty(&self) -> bool {
        self.part.is_none() && self.instances.is_empty() && self.problems.is_empty()
    }

    /// The part the firmware is built for.
    pub fn part(&self) -> Option<&str> {
        self.part.as_deref()
    }

    /// Accepted instances in name order.
    pub fn instances(&self) -> &[Instance] {
        &self.instances
    }

    pub fn instance(&self, name: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.name == name)
    }

    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }
}

/// `UART4` before `UART10`.
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let key = |name: &str| {
        let kind = name.trim_end_matches(|c: char| c.is_ascii_digit());
        let number = name[kind.len()..].parse::<u32>().ok();
        (kind.to_owned(), number, name.to_owned())
    };
    key(a).cmp(&key(b))
}

/// Custom keys take the type of their signal.
fn fits(key: &MetricKey, capability: &Capability) -> bool {
    matches!(key, MetricKey::Custom(_))
        || capability
            .signature(Operation::Read)
            .and_then(crate::Signature::output)
            .is_some_and(|d| d.ty == Type::Scalar(ScalarType::U32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Catalog, Descriptor, Role, Signature};

    fn owned(rows: &[(&str, &str)]) -> Vec<(String, String)> {
        rows.iter()
            .map(|(k, v)| ((*k).into(), (*v).into()))
            .collect()
    }

    fn catalog() -> Catalog {
        let mut catalog = Catalog::default();
        for (id, ty, read) in [
            ("rx.overruns", ScalarType::U32, true),
            ("rx.level", ScalarType::F32, true),
            ("rx.stream", ScalarType::U32, false),
        ] {
            let d = Descriptor::scalar(ty);
            let operation = if read {
                Signature::Read(d)
            } else {
                Signature::Subscribe(d)
            };
            catalog
                .declare(Capability::new(
                    id.parse().unwrap(),
                    vec![Role::Signal],
                    vec![operation],
                ))
                .unwrap();
        }
        catalog
    }

    fn checked(parts: &[&str], instances: &[(&str, &[(&str, &str)])]) -> Associations {
        let catalog = catalog();
        Associations::new(
            parts.iter().map(|&p| p.into()).collect(),
            instances
                .iter()
                .map(|(name, rows)| ((*name).into(), owned(rows)))
                .collect(),
            vec![],
        )
        .check_signals(|id| catalog.get(id))
    }

    fn kinds(a: &Associations) -> Vec<(ProblemKind, &str)> {
        a.problems()
            .iter()
            .map(|p| (p.kind, p.resource.as_str()))
            .collect()
    }

    const PART: &str = "STM32H723VG";

    #[test]
    fn keys_have_a_meaning_only_on_their_kind_of_peripheral() {
        let a = checked(
            &[PART],
            &[
                (
                    "USART10",
                    &[("rx_overrun", "rx.overruns"), ("dma_level", "rx.level")],
                ),
                ("USART2", &[]),
                ("TIM1", &[("rx_overrun", "rx.level")]),
            ],
        );
        assert_eq!(a.problems(), []);
        assert_eq!(a.part(), Some(PART));
        let names: Vec<_> = a.instances().iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["TIM1", "USART2", "USART10"]);
        let keys: Vec<_> = a
            .instances()
            .iter()
            .flat_map(|i| &i.metrics)
            .map(|m| (m.key.clone(), m.key.label()))
            .collect();
        assert_eq!(
            keys,
            [
                (MetricKey::Custom("rx_overrun".into()), "rx_overrun"),
                (MetricKey::RxOverrun, "Driver overrun reports"),
                (MetricKey::Custom("dma_level".into()), "dma_level"),
            ]
        );
    }

    #[test]
    fn a_bad_metric_leaves_its_neighbours_and_names_itself() {
        let a = checked(
            &[PART],
            &[(
                "USART1",
                &[
                    ("rx_overrun", "rx.overruns"),
                    ("rx_framing", "rx.level"),
                    ("rx_noise", "rx.stream"),
                    ("idle", "rx.idle"),
                    ("late", "rx.overruns"),
                    ("late", "rx.level"),
                    ("Loud", "rx.level"),
                    ("space", "rx level"),
                ],
            )],
        );
        assert_eq!(a.instances()[0].metrics.len(), 1);
        assert_eq!(
            kinds(&a),
            [
                (ProblemKind::DuplicateMetric, "USART1.late"),
                (ProblemKind::Malformed, "USART1.Loud"),
                (ProblemKind::Malformed, "USART1.space"),
                (ProblemKind::WrongType, "USART1.rx_framing"),
                (ProblemKind::WrongType, "USART1.rx_noise"),
                (ProblemKind::UnknownCapability, "USART1.idle"),
            ]
        );
        assert_eq!(
            a.problems()[5].to_string(),
            "USART1.idle: no signal rx.idle"
        );
        let catalog = catalog();
        assert_eq!(a.clone().check_signals(|id| catalog.get(id)), a);
    }

    #[test]
    fn one_part_must_match_the_selected_chip() {
        let usart: &[(&str, &[(&str, &str)])] = &[("USART1", &[("rx_overrun", "rx.overruns")])];
        for (parts, kind) in [
            (&[][..], ProblemKind::MissingPart),
            (&[PART, "STM32F407VG"], ProblemKind::ConflictingParts),
            (&[PART, PART], ProblemKind::ConflictingParts),
            (&["STM32H7"], ProblemKind::Malformed),
        ] {
            let a = checked(parts, usart);
            assert_eq!(a.instances(), [], "{parts:?}");
            assert_eq!(a.problems().len(), 1, "{parts:?}");
            assert_eq!(a.problems()[0].kind, kind);
        }

        let a = checked(&[PART], usart);
        assert_eq!(a.clone().check_chip("stm32h723vg"), a);
        let other = a.check_chip("STM32F407VG");
        assert_eq!(other.instances(), []);
        assert_eq!(kinds(&other), [(ProblemKind::PartMismatch, PART)]);
        assert_eq!(other.clone().check_chip("STM32F407VG"), other);
        // A chip without peripherals is a complete declaration.
        assert_eq!(checked(&[PART], &[]).problems(), []);
    }

    #[test]
    fn repeated_and_absent_instances_are_set_aside() {
        let a = checked(
            &[PART],
            &[
                ("USART1", &[]),
                ("USART1", &[]),
                ("usart2", &[]),
                ("USART3", &[]),
                ("USART9", &[]),
            ],
        )
        .check_instances(|name| name == "USART3");
        assert_eq!(a.instances().len(), 1);
        assert!(a.instance("USART3").is_some());
        assert_eq!(
            kinds(&a),
            [
                (ProblemKind::DuplicateInstance, "USART1"),
                (ProblemKind::Malformed, "usart2"),
                (ProblemKind::UnknownInstance, "USART9"),
            ]
        );
    }

    #[test]
    fn text_from_an_image_is_bounded_and_printable() {
        let name = format!("\u{1b}[31m{}", "A".repeat(10_000));
        let a = checked(&[PART], &[(&name, &[])]);
        let resource = &a.problems()[0].resource;
        assert_eq!(resource.chars().count(), MAX_TEXT);
        assert!(resource.starts_with("[31mAAA"));

        let many: Vec<_> = (0..200).map(|i| (format!("bad-{i}"), vec![])).collect();
        let a = Associations::new(vec![PART.into()], many, vec![]);
        assert_eq!(a.problems().len(), MAX_PROBLEMS);
        assert!(Associations::default().is_empty() && !a.is_empty());
    }
}
