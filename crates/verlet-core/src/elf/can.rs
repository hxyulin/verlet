//! Reads the CAN observer records of `.verlet.ext`. Nothing here can make
//! the image, its `.verlet` catalog or its other extensions unusable.

use std::ops::Range;

use object::Object;
use serde::{Deserialize, de};
use verlet_firmware::{can::wire, swd};

use super::{ElfIndex, SignalSource, ext, firmware};
use crate::can::{self, Observer, Observers, Problem, ProblemKind};

impl ElfIndex {
    /// The CAN receive observers this build exports. Empty for an image
    /// without them.
    pub fn can(&self) -> &Observers {
        &self.can
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    #[serde(rename = "domain")]
    _domain: de::IgnoredAny,
    #[serde(rename = "v")]
    _v: de::IgnoredAny,
    id: String,
    instance: Option<String>,
    capacity: u32,
    payload: u32,
}

fn malformed(resource: String, message: impl ToString) -> Problem {
    Problem {
        kind: ProblemKind::Malformed,
        resource,
        message: message.to_string(),
    }
}

pub(super) fn load(file: &object::File<'_>, index: &ElfIndex) -> Observers {
    let identity = index.artifact.identity();
    let data = match ext::section(file) {
        Ok(None) => return Observers::default(),
        Ok(Some(data)) => data,
        Err(e) => {
            return Observers::new(identity, vec![], vec![malformed(ext::SECTION.into(), e)]);
        }
    };
    let (rows, mut problems) = parse(&data);
    let mut observers = Vec::new();
    // Each record costs a pass over the symbol table.
    if rows.len() > can::MAX_OBSERVERS {
        problems.push(malformed(
            ext::SECTION.into(),
            format!("more than {} observers", can::MAX_OBSERVERS),
        ));
        return Observers::new(identity, vec![], problems);
    }
    for row in rows {
        match locate(file, &row) {
            Ok(observer) => observers.push(observer),
            Err(problem) => problems.push(problem),
        }
    }
    let mut observers = Observers::new(identity, observers, problems);
    observers.reject_overlaps(&sdk_storage(index));
    observers
}

/// The declared layout alone selects the symbol size. The record holds no
/// address, and a symbol of any other size is another version or a mistake.
fn locate(file: &object::File<'_>, row: &Row) -> Result<Observer, Problem> {
    let problem = |kind, message: &str| Problem {
        kind,
        resource: row.id.clone(),
        message: message.into(),
    };
    let id = row
        .id
        .parse()
        .map_err(|_| problem(ProblemKind::Malformed, "not a capability ID"))?;
    let size = can::size(row.capacity, row.payload).ok_or_else(|| {
        problem(
            ProblemKind::Malformed,
            &format!(
                "no layout has {} frames of {} payload bytes",
                row.capacity, row.payload
            ),
        )
    })?;
    let name = format!("{}{}", wire::SYMBOL_PREFIX, row.id);
    if file.architecture() != object::Architecture::Arm {
        return Err(problem(ProblemKind::InvalidSymbol, "expected an Arm image"));
    }
    let address = firmware::writable_static(file, &name, size)
        .map_err(|()| {
            problem(
                ProblemKind::InvalidSymbol,
                &format!("{name} is not one writable static of {size} bytes"),
            )
        })?
        .ok_or_else(|| {
            problem(
                ProblemKind::MissingSymbol,
                &format!("the image does not define {name}"),
            )
        })?;
    Ok(Observer {
        id,
        instance: row.instance.clone(),
        capacity: row.capacity,
        payload: row.payload,
        address,
    })
}

/// Blocks that belong to the SDK. An unreadable catalog has no known storage.
fn sdk_storage(index: &ElfIndex) -> Vec<Range<u64>> {
    let words = |address: u64, words: usize| address..address + (words * 4) as u64;
    let identity = index.artifact.identity();
    let mut owned = Vec::new();
    if let Some(id) = identity {
        owned.push(words(id.address, swd::wire::IDENTITY_WORDS));
    }
    for signal in index.firmware.iter().flatten() {
        if let Some(mailbox) = signal.mailbox {
            let size = if identity.is_some() {
                swd::wire::WORDS_V2
            } else {
                swd::wire::WORDS
            };
            owned.push(words(mailbox, size));
        }
        if let Some(read) = signal
            .read_binding()
            .filter(|read| read.source == SignalSource::Mirror)
        {
            // A parameter slot holds its value, revision and key.
            let size = if signal.mailbox.is_some() {
                12
            } else {
                read.read.ty.width()
            };
            owned.push(read.read.address..read.read.address + size);
        }
    }
    owned
}

fn parse(data: &[u8]) -> (Vec<Row>, Vec<Problem>) {
    let mut rows = Vec::new();
    let mut problems = Vec::new();
    for (number, line) in ext::records(data) {
        let record = || format!("record {number}");
        // The STM32 reader reports a line that names no domain at all.
        if ext::domain(line).as_deref() != Some("can") {
            continue;
        }
        let name = |field| ext::text(line, field).unwrap_or_else(record);
        match ext::version(line) {
            Some(1) => match serde_json::from_slice(line) {
                Ok(row) => rows.push(row),
                Err(e) => problems.push(malformed(name("id"), e)),
            },
            Some(v) => problems.push(Problem {
                kind: ProblemKind::UnsupportedVersion,
                resource: name("id"),
                message: format!("unsupported can version {v}"),
            }),
            None => problems.push(malformed(name("id"), "missing version")),
        }
    }
    (rows, problems)
}

#[cfg(test)]
mod tests;
