//! Reads the STM32 records of `.verlet.ext`. Nothing in this section can
//! make the image or its `.verlet` catalog unusable.

use object::{Object, ObjectSection};
use serde::{Deserialize, de};

use super::{ElfIndex, Error};
use crate::stm32::{Associations, Problem, ProblemKind};

const SECTION: &str = ".verlet.ext";
const MAX_SECTION: u64 = 64 << 10;

impl ElfIndex {
    /// The STM32 peripherals this build declares, checked against its own
    /// [signals](ElfIndex::firmware). Empty for an image without them.
    pub fn stm32(&self) -> &Associations {
        &self.stm32
    }
}

/// The section can hold records of other domains and later versions.
#[derive(Deserialize)]
struct Envelope {
    domain: String,
    v: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chip {
    #[serde(rename = "domain")]
    _domain: de::IgnoredAny,
    #[serde(rename = "v")]
    _v: de::IgnoredAny,
    chip: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Instance {
    #[serde(rename = "domain")]
    _domain: de::IgnoredAny,
    #[serde(rename = "v")]
    _v: de::IgnoredAny,
    instance: String,
    metrics: Metrics,
}

/// A JSON object in source order, so that a repeated key stays visible.
struct Metrics(Vec<(String, String)>);

impl<'de> Deserialize<'de> for Metrics {
    fn deserialize<D: de::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Metrics;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of signal IDs")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Metrics, A::Error> {
                let mut rows = Vec::new();
                while let Some(row) = map.next_entry()? {
                    rows.push(row);
                }
                Ok(Metrics(rows))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

fn malformed(resource: String, message: impl ToString) -> Problem {
    Problem {
        kind: ProblemKind::Malformed,
        resource,
        message: message.to_string(),
    }
}

pub(super) fn load(file: &object::File<'_>, index: &ElfIndex) -> Associations {
    let associations = match section(file) {
        Ok(None) => return Associations::default(),
        Ok(Some(data)) => parse(&data),
        Err(e) => Associations::new(vec![], vec![], vec![malformed(SECTION.into(), e)]),
    };
    match &index.firmware {
        Ok(signals) => associations.check_signals(|id| {
            signals
                .iter()
                .map(|s| s.declaration())
                .find(|cap| cap.id == *id)
        }),
        Err(_) if associations.instances().is_empty() => associations,
        Err(e) => associations.reject(
            ProblemKind::InvalidCatalog,
            ".verlet",
            format!("cannot check peripheral signals: {e}"),
        ),
    }
}

fn section(file: &object::File<'_>) -> Result<Option<Vec<u8>>, Error> {
    let mut sections = file
        .sections()
        .filter(|s| s.name_bytes().ok() == Some(SECTION.as_bytes()));
    let Some(section) = sections.next() else {
        return Ok(None);
    };
    if sections.next().is_some() {
        return Err(Error::Malformed("duplicate section"));
    }
    if section.size() > MAX_SECTION {
        return Err(Error::Malformed("section exceeds 64 KiB"));
    }
    Ok(Some(section.data()?.to_vec()))
}

fn parse(data: &[u8]) -> Associations {
    let mut parts = Vec::new();
    let mut instances = Vec::new();
    let mut problems = Vec::new();
    for (i, line) in data.split(|&b| b == b'\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let record = || format!("record {}", i + 1);
        let envelope: Envelope = match serde_json::from_slice(line) {
            Ok(envelope) => envelope,
            Err(e) => {
                problems.push(malformed(record(), e));
                continue;
            }
        };
        if envelope.domain != "stm32" {
            continue;
        }
        if envelope.v != 1 {
            problems.push(Problem {
                kind: ProblemKind::UnsupportedVersion,
                resource: record(),
                message: format!("unsupported stm32 version {}", envelope.v),
            });
            continue;
        }
        if let Ok(row) = serde_json::from_slice::<Chip>(line) {
            parts.push(row.chip);
            continue;
        }
        match serde_json::from_slice::<Instance>(line) {
            Ok(row) => instances.push((row.instance, row.metrics.0)),
            Err(e) => {
                // Name the instance if the record still has one.
                let name = serde_json::from_slice::<serde_json::Value>(line)
                    .ok()
                    .and_then(|v| Some(v.get("instance")?.as_str()?.to_owned()));
                problems.push(malformed(name.unwrap_or_else(record), e));
            }
        }
    }
    Associations::new(parts, instances, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHIP: &str = r#"{"domain":"stm32","v":1,"chip":"STM32H723VG"}"#;

    fn problems(a: &Associations) -> Vec<(ProblemKind, &str)> {
        a.problems()
            .iter()
            .map(|p| (p.kind, p.resource.as_str()))
            .collect()
    }

    #[test]
    fn a_bad_record_leaves_the_others() {
        let data = [
            r#"{"domain":"stm32","v":1,"instance":"USART1","metrics":{"rx_noise":"a","idle":"b","idle":"c"}}"#,
            r#"{"domain":"nxp","v":7,"anything":[1]}"#,
            "not json",
            r#"{"domain":"stm32","v":2,"instance":"SPI1"}"#,
            CHIP,
            r#"{"domain":"stm32","v":1,"instance":"SPI1","metrics":{},"address":1}"#,
            r#"{"domain":"stm32","v":1,"instance":"SPI2","metrics":{"idle":4}}"#,
            r#"{"domain":"stm32","v":1}"#,
            "",
        ]
        .join("\n");
        let a = parse(data.as_bytes());
        assert_eq!(a.part(), Some("STM32H723VG"));
        assert_eq!(a.instances().len(), 1);
        assert_eq!(a.instances()[0].metrics.len(), 1);
        assert_eq!(
            problems(&a),
            [
                (ProblemKind::Malformed, "record 3"),
                (ProblemKind::UnsupportedVersion, "record 4"),
                (ProblemKind::Malformed, "SPI1"),
                (ProblemKind::Malformed, "SPI2"),
                (ProblemKind::Malformed, "record 8"),
                (ProblemKind::DuplicateMetric, "USART1.idle"),
            ]
        );
    }

    #[test]
    fn unreadable_bytes_are_one_problem_per_line() {
        let a = parse(&[&b"\xff\xfe\n"[..], CHIP.as_bytes(), b"\n"].concat());
        assert_eq!(a.part(), Some("STM32H723VG"));
        assert_eq!(problems(&a), [(ProblemKind::Malformed, "record 1")]);
    }
}
