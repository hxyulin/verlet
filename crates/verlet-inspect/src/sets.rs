//! Version 1 stores decimal strings. Decode to exact typed values at the file boundary.
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::{io::Read, path::Path};
use verlet_core::{CapabilityId, Limits, ScalarType, Unit, Value};

pub const MAX_ROWS: usize = 128;
const MAX_BYTES: usize = 64 * 1024;

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elf_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub version: u32,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    pub parameters: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    #[serde(flatten)]
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Content {
    Record { fields: Vec<Field> },
    Scalar(Field),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "WireField", into = "WireField")]
pub struct Field {
    pub name: Option<String>,
    pub ty: ScalarType,
    pub unit: Option<String>,
    pub value: Value,
    pub limits: Option<Limits>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireField {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(rename = "type")]
    ty: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    unit: Option<String>,
    value: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    choices: Option<[String; 2]>,
}

impl TryFrom<WireField> for Field {
    type Error = &'static str;

    fn try_from(raw: WireField) -> Result<Self, Self::Error> {
        use ScalarType::*;
        let ty = match raw.ty.as_str() {
            "u8" => U8,
            "u16" => U16,
            "u32" => U32,
            "u64" => U64,
            "i8" => I8,
            "i16" => I16,
            "i32" => I32,
            "bool" => Bool,
            "f32" => F32,
            _ => return Err("Unknown scalar type"),
        };
        if raw
            .unit
            .as_ref()
            .is_some_and(|u| u.parse::<Unit>().is_err())
        {
            return Err("Invalid unit");
        }
        let parse = |text: &str| ty.parse_input(text).ok_or("Invalid scalar value");
        let limits = match (raw.min, raw.max, raw.choices) {
            (None, None, None) => None,
            (Some(a), Some(b), None) => Some(match (parse(&a)?, parse(&b)?) {
                (Value::F32(a), Value::F32(b)) if a <= b => Limits::F32(a, b),
                (Value::U64(a), Value::U64(b)) if a <= b => Limits::U64(a, b),
                _ => return Err("Invalid range"),
            }),
            (None, None, Some([a, b])) => Some(match (parse(&a)?, parse(&b)?) {
                (Value::F32(a), Value::F32(b)) if a != b => Limits::F32Either(a, b),
                _ => return Err("Invalid choices"),
            }),
            _ => return Err("Specify min and max together or two choices"),
        };
        Ok(Self {
            name: raw.name,
            ty,
            unit: raw.unit,
            value: parse(&raw.value)?,
            limits,
        })
    }
}

impl From<Field> for WireField {
    fn from(f: Field) -> Self {
        let (min, max, choices) = match f.limits {
            Some(Limits::F32(a, b)) => (Some(a.to_string()), Some(b.to_string()), None),
            Some(Limits::U64(a, b)) => (Some(a.to_string()), Some(b.to_string()), None),
            Some(Limits::F32Either(a, b)) => (None, None, Some([a.to_string(), b.to_string()])),
            None => (None, None, None),
        };
        Self {
            name: f.name,
            ty: f.ty.to_string(),
            unit: f.unit,
            value: f.value.to_string(),
            min,
            max,
            choices,
        }
    }
}

impl Entry {
    pub fn fields(&self) -> &[Field] {
        match &self.content {
            Content::Scalar(f) => std::slice::from_ref(f),
            Content::Record { fields } => fields,
        }
    }
}

impl Document {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > MAX_BYTES {
            return Err("Parameter set exceeds 64 KiB".into());
        }
        let doc: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        doc.validate()?;
        Ok(doc)
    }

    /// Check the document before resolving any parameter in a live session.
    pub fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err("Unsupported parameter set version".into());
        }
        if self.name.trim().is_empty() || self.name.contains(char::is_control) {
            return Err("Provide a set name".into());
        }
        if let Some(source) = &self.source {
            let hex = |s: &str, len| {
                s.len() == len
                    && s.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            };
            if source
                .target
                .as_ref()
                .is_some_and(|s| s.trim().is_empty() || s.contains(char::is_control))
                || source.elf_sha256.as_ref().is_some_and(|s| !hex(s, 64))
                || source.build_id.as_ref().is_some_and(|s| !hex(s, 40))
            {
                return Err("Invalid set source".into());
            }
        }
        if !(1..=MAX_ROWS).contains(&self.parameters.len()) {
            return Err(format!("Expected 1 to {MAX_ROWS} parameters"));
        }
        let mut ids = HashSet::new();
        for row in &self.parameters {
            if row.id.parse::<CapabilityId>().is_err() || !ids.insert(&row.id) {
                return Err(format!("Invalid or duplicate parameter ID {}", row.id));
            }
            let mut names = HashSet::new();
            if row.fields().is_empty()
                || row
                    .fields()
                    .iter()
                    .any(|field| match (&row.content, &field.name) {
                        (Content::Scalar(_), None) => false,
                        (Content::Record { .. }, Some(name)) => {
                            name.is_empty()
                                || name.trim() != name
                                || name.contains(['.', '[', ']'])
                                || name.contains(char::is_control)
                                || !names.insert(name)
                        }
                        _ => true,
                    })
            {
                return Err(format!("Invalid or duplicate fields for {}", row.id));
            }
        }
        Ok(())
    }

    pub fn open(path: &Path) -> Result<Self, String> {
        let mut text = String::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_string(&mut text))
            .map_err(|e| e.to_string())?;
        Self::parse(&text)
    }
}

impl Entry {
    /// Return the exact value of a validated parameter entry.
    pub fn value(&self) -> Value {
        match &self.content {
            Content::Scalar(f) => f.value.clone(),
            Content::Record { fields } => Value::Record(
                fields
                    .iter()
                    .map(|f| {
                        (
                            f.name.clone().expect("validated field name"),
                            f.value.clone(),
                        )
                    })
                    .collect(),
            ),
        }
    }
}

impl Document {
    pub fn find(&self, id: &str) -> Option<&Entry> {
        self.parameters.iter().find(|p| p.id == id)
    }
}

/// The plan ID becomes the attempt ID at submission. A lost response never
/// requires guessing whether it is safe to send another write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    pub plan_id: crate::EditId,
    pub expires_in_seconds: u64,
    pub name: String,
    pub source: Option<Source>,
    pub target: String,
    pub probe: Option<String>,
    pub build_id: Option<String>,
    pub rows: Vec<PreviewRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreviewRow {
    pub proposed: Entry,
    pub active: Option<Entry>,
    pub bounds_changed: bool,
    /// Only rows without a reason can be selected.
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub attempt_id: crate::EditId,
    pub completed: usize,
    pub total: usize,
    pub cancelling: bool,
    pub stopped: Option<String>,
    /// Absent while work is pending. Final reports include unsent rows.
    pub rows: Option<Vec<ResultRow>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResultRow {
    pub id: String,
    pub before: crate::ParameterValue,
    pub proposed: crate::ParameterValue,
    pub observed: Option<crate::ParameterValue>,
    pub outcome: crate::Outcome,
    pub message: Option<String>,
}
