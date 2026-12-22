//! The `*.verlet-experiment.toml` file. It names recordings, anchors and
//! settings. Samples stay in MCAP and parameter values in their own files.
use super::{EdgeSettings, Key, MEASUREMENT, Method, Roles, Scan, Source};
use crate::{
    acquire::Span,
    trigger::{Bound, Edge, Slope},
};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    path::{Path, PathBuf},
};
use verlet_core::Selector;

pub const FORMAT: u32 = 1;
pub const EXTENSION: &str = "verlet-experiment.toml";
const LIMIT: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u32,
    /// Version of the measurement rules that produced the saved comparison.
    pub measurement: u32,
    pub name: String,
    /// `edge` or `trial`.
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<EdgeFile>,
    pub baseline: RunFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate: Option<RunFile>,
}

/// A threshold in the form it was entered.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Number {
    Integer(i64),
    Float(f64),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EdgeFile {
    /// `rising` or `falling`.
    pub slope: String,
    pub level: Number,
    pub hysteresis: Number,
    pub before_us: u64,
    pub after_us: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunFile {
    /// Path relative to the manifest, or a bare file name to locate.
    pub recording: String,
    pub sha256: String,
    pub clock: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Identity the recorder verified for the response stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    pub anchor: AnchorFile,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<SetRef>,
    pub roles: Vec<RoleFile>,
}

/// The sample at zero. A trial counter can wrap, so it is not stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnchorFile {
    pub channel: usize,
    pub sequence: u64,
    pub time_us: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetRef {
    pub path: String,
    pub sha256: String,
    /// `provided`: a file supplied after the fact.
    pub provenance: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Step {
    Field(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoleFile {
    /// `response`, `command`, `marker`, `gain` or `changed`.
    pub role: String,
    pub channel: usize,
    pub id: String,
    pub selection: Vec<Step>,
    #[serde(rename = "type")]
    pub ty: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub binding: String,
    pub rate_hz: u32,
}

/// The manifest as it is on disk, for a later checked save.
pub struct Saved {
    pub path: PathBuf,
    pub text: String,
}

fn hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Header {
            format: u32,
        }
        let header: Header = toml::from_str(text).map_err(|e| e.to_string())?;
        if header.format != FORMAT {
            return Err(format!("Unsupported experiment format {}", header.format));
        }
        let manifest: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        manifest.method()?;
        for run in std::iter::once(&manifest.baseline).chain(&manifest.candidate) {
            run.roles()?;
            if !hex(&run.sha256) || run.set.as_ref().is_some_and(|s| !hex(&s.sha256)) {
                return Err("A SHA-256 must be 64 lowercase hex digits".into());
            }
            if run.set.as_ref().is_some_and(|s| s.provenance != "provided") {
                return Err("Unknown parameter set provenance".into());
            }
            run.clock
                .parse::<verlet_core::ClockSource>()
                .map_err(|_| "Unknown clock")?;
        }
        Ok(manifest)
    }

    pub fn open(path: &Path) -> Result<(Self, Saved), String> {
        let mut text = String::new();
        std::fs::File::open(path)
            .map_err(|e| e.to_string())?
            .take(LIMIT + 1)
            .read_to_string(&mut text)
            .map_err(|e| e.to_string())?;
        if text.len() as u64 > LIMIT {
            return Err("Experiment exceeds 256 KiB".into());
        }
        let manifest = Self::parse(&text)?;
        Ok((
            manifest,
            Saved {
                path: path.to_owned(),
                text,
            },
        ))
    }

    /// Writes a new file, or replaces the one this session opened or wrote.
    pub fn save(&self, path: &Path, previous: Option<&Saved>) -> Result<Saved, String> {
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        Self::parse(&text)?;
        match previous.filter(|p| p.path == path) {
            Some(prior) => crate::workspace::replace(path, &text, &prior.text, "Experiment")?,
            None => crate::workspace::save_copy(path, &text)?,
        }
        Ok(Saved {
            path: path.to_owned(),
            text,
        })
    }

    /// Whether this version knows the rules that measured the saved pair.
    pub fn measurable(&self) -> bool {
        self.measurement == MEASUREMENT
    }

    pub fn method(&self) -> Result<Method, String> {
        match (self.method.as_str(), &self.edge) {
            ("trial", None) => Ok(Method::Trial),
            ("edge", Some(edge)) => {
                let slope = match edge.slope.as_str() {
                    "rising" => Slope::Rising,
                    "falling" => Slope::Falling,
                    _ => return Err("Unknown edge direction".into()),
                };
                let bound = |n: Number| match n {
                    Number::Integer(n) => Bound::Integer(n.into()),
                    Number::Float(n) => Bound::Float(n),
                };
                let (level, hysteresis) = (bound(edge.level), bound(edge.hysteresis));
                if [level, hysteresis]
                    .iter()
                    .any(|b| matches!(b, Bound::Float(n) if !n.is_finite()))
                {
                    return Err("Edge thresholds must be finite".into());
                }
                Edge::new(slope, level, hysteresis)?;
                let span = Span::new(edge.before_us, edge.after_us)?;
                if span.post_us == 0 {
                    return Err("The window must extend past the step".into());
                }
                Ok(Method::Edge(EdgeSettings {
                    slope,
                    level,
                    hysteresis,
                    span,
                }))
            }
            _ => Err("Unknown anchor method".into()),
        }
    }

    /// The top of a manifest for these settings. Runs are added by the caller.
    pub fn settings(name: String, method: &Method) -> Result<(String, Option<EdgeFile>), String> {
        if name.trim().is_empty() {
            return Err("Name the experiment before saving.".into());
        }
        let Method::Edge(edge) = method else {
            return Ok(("trial".into(), None));
        };
        let number = |b: Bound| match b {
            Bound::Integer(n) => i64::try_from(n)
                .map(Number::Integer)
                .map_err(|_| "The level is too large to save".to_owned()),
            Bound::Float(n) => Ok(Number::Float(n)),
        };
        Ok((
            "edge".into(),
            Some(EdgeFile {
                slope: match edge.slope {
                    Slope::Rising => "rising",
                    Slope::Falling => "falling",
                }
                .into(),
                level: number(edge.level)?,
                hysteresis: number(edge.hysteresis)?,
                before_us: edge.span.pre_us,
                after_us: edge.span.post_us,
            }),
        ))
    }
}

impl RoleFile {
    fn key(&self) -> Result<Key, String> {
        Ok(Key {
            id: self
                .id
                .parse()
                .map_err(|_| format!("Invalid capability ID {}", self.id))?,
            selection: self
                .selection
                .iter()
                .map(|step| match step {
                    Step::Field(name) => Selector::Field(name.clone()),
                    Step::Index(index) => Selector::Index(*index),
                })
                .collect(),
        })
    }
}

impl RunFile {
    /// One entry per column of the scan, in column order.
    pub fn new(scan: &Scan, recording: String, anchor: AnchorFile) -> Self {
        let source = &scan.source;
        let roles = scan
            .roles
            .iter()
            .map(|&(role, channel)| {
                let key = source.key(channel);
                let declared = source.declared(channel).expect("scanned scalar");
                RoleFile {
                    role: role.into(),
                    channel: source.channels[channel].stream,
                    id: key.id.to_string(),
                    selection: key
                        .selection
                        .into_iter()
                        .map(|step| match step {
                            Selector::Field(name) => Step::Field(name),
                            Selector::Index(index) => Step::Index(index),
                        })
                        .collect(),
                    ty: declared.ty.to_string(),
                    unit: declared.unit.map(|u| u.to_string()),
                    binding: declared.binding.to_string(),
                    rate_hz: declared.rate_hz,
                }
            })
            .collect();
        Self {
            recording,
            sha256: source.sha256.clone(),
            clock: scan.facts.clock.to_string(),
            note: None,
            build_id: None,
            boot_id: None,
            anchor,
            set: None,
            roles,
        }
    }

    fn role(&self, name: &str) -> Result<Option<Key>, String> {
        let mut found = self.roles.iter().filter(|r| r.role == name);
        let key = found.next().map(RoleFile::key).transpose()?;
        if found.next().is_some() {
            return Err(format!("The {name} role is mapped twice"));
        }
        Ok(key)
    }

    pub fn roles(&self) -> Result<Roles, String> {
        Ok(Roles {
            response: self
                .role("response")?
                .ok_or("A run needs a response role")?,
            command: Some(self.role("command")?.ok_or("A run needs a command role")?),
        })
    }

    /// Checks every saved declaration against the recording's own.
    pub fn verify(&self, source: &Source) -> Result<(), String> {
        for role in &self.roles {
            let key = role.key()?;
            let differs = || format!("{key} is declared differently in {}", source.name);
            let channel = (0..source.channels.len())
                .find(|&c| source.channels[c].stream == role.channel && source.key(c) == key)
                .ok_or_else(differs)?;
            let declared = source.declared(channel).ok_or_else(differs)?;
            if declared.ty.to_string() != role.ty
                || declared.unit.map(|u| u.to_string()) != role.unit
                || declared.binding.to_string() != role.binding
                || declared.rate_hz != role.rate_hz
                || source.clock(channel).to_string() != self.clock
            {
                return Err(differs());
            }
        }
        Ok(())
    }
}

/// How a manifest names a file: relative when the file is inside the
/// manifest's directory, otherwise the bare name for a later Locate.
pub fn hint(manifest: &Path, file: &Path) -> String {
    crate::workspace::relative_hint(manifest, file).unwrap_or_else(|| {
        file.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    })
}

/// Appends the extension unless the name already ends in `.toml`.
pub fn named(mut path: PathBuf) -> Result<PathBuf, String> {
    if path.extension().is_none() {
        path.set_extension(EXTENSION);
    }
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
    {
        return Err(format!("Use a .{EXTENSION} file name"));
    }
    Ok(path)
}

pub fn is_manifest(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(EXTENSION))
}
