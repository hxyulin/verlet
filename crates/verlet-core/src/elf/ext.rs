//! The `.verlet.ext` section: one JSON record per line, from any domain.

use object::{Object, ObjectSection};
use serde_json::Value;

use super::Error;

pub(super) const SECTION: &str = ".verlet.ext";
const MAX_SECTION: u64 = 64 << 10;

pub(super) fn section(file: &object::File<'_>) -> Result<Option<Vec<u8>>, Error> {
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

/// The records with their line numbers, from one.
pub(super) fn records(data: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    data.split(|&b| b == b'\n')
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .map(|(i, line)| (i + 1, line))
}

fn field(line: &[u8], name: &str) -> Option<Value> {
    match serde_json::from_slice(line).ok()? {
        Value::Object(mut fields) => fields.remove(name),
        _ => None,
    }
}

pub(super) fn text(line: &[u8], name: &str) -> Option<String> {
    match field(line, name)? {
        Value::String(text) => Some(text),
        _ => None,
    }
}

/// The domain of a readable record, even if the rest of it is wrong.
pub(super) fn domain(line: &[u8]) -> Option<String> {
    text(line, "domain")
}

pub(super) fn version(line: &[u8]) -> Option<u64> {
    field(line, "v")?.as_u64()
}
