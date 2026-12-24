//! Cargo metadata and artifact selection.
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Binary {
    pub package_id: String,
    pub package: String,
    pub bin: String,
    pub default_member: bool,
    pub required_features: Vec<String>,
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Options {
    /// Empty selects Cargo's default dev profile.
    pub profile: String,
    /// Empty leaves the target to the project's Cargo configuration.
    pub triple: String,
    pub features: String,
    pub no_default_features: bool,
    pub locked: bool,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_default_members: Vec<String>,
}
#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    targets: Vec<Target>,
    features: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

#[cfg(not(target_family = "wasm"))]
pub fn discover(dir: &Path, locked: bool, cancel: &AtomicBool) -> Result<Vec<Binary>, String> {
    let mut cmd = super::command(dir, "cargo");
    cmd.args(["metadata", "--no-deps", "--format-version=1"]);
    if locked {
        cmd.arg("--locked");
    }
    let (bytes, _) = super::run(cmd, cancel, super::Capture::Json)?;
    binaries(&bytes)
}

fn binaries(bytes: &[u8]) -> Result<Vec<Binary>, String> {
    let meta: Metadata =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid Cargo metadata: {e}"))?;
    let mut bins = vec![];
    for p in meta.packages {
        for t in p.targets {
            if t.kind.iter().any(|k| k == "bin") {
                bins.push(Binary {
                    default_member: meta.workspace_default_members.contains(&p.id),
                    package_id: p.id.clone(),
                    package: p.name.clone(),
                    bin: t.name,
                    required_features: t.required_features,
                    features: p.features.keys().cloned().collect(),
                });
            }
        }
    }
    bins.sort_by(|a, b| (&a.package, &a.bin).cmp(&(&b.package, &b.bin)));
    if bins.is_empty() {
        return Err("No binary targets in this Cargo workspace".into());
    }
    Ok(bins)
}

impl Binary {
    pub fn arguments(&self, opts: &Options) -> Vec<String> {
        let mut args = vec![
            "build".into(),
            "--message-format=json-render-diagnostics".into(),
            format!("--package={}", self.package),
            format!("--bin={}", self.bin),
        ];
        for (key, value) in [
            ("profile", &opts.profile),
            ("target", &opts.triple),
            ("features", &opts.features),
        ] {
            if !value.trim().is_empty() {
                args.push(format!("--{key}={}", value.trim()));
            }
        }
        if opts.no_default_features {
            args.push("--no-default-features".into());
        }
        if opts.locked {
            args.push("--locked".into());
        }
        args
    }

    pub(super) fn executable(&self, messages: &[u8]) -> Result<PathBuf, String> {
        let mut found = None;
        let mut complete = false;
        for line in messages.split(|b| *b == b'\n') {
            let Ok(m) = serde_json::from_slice::<serde_json::Value>(line) else {
                continue;
            };
            if m["reason"] == "build-finished" {
                complete = m["success"] == true;
                continue;
            }
            if m["reason"] != "compiler-artifact"
                || m["package_id"] != self.package_id
                || m["target"]["name"] != self.bin
                || m["target"]["kind"] != serde_json::json!(["bin"])
            {
                continue;
            }
            let Some(path) = m["executable"].as_str() else {
                continue;
            };
            if found.replace(PathBuf::from(path)).is_some() {
                return Err("Cargo returned several executables. Choose one target triple.".into());
            }
        }
        if !complete {
            return Err("Cargo did not report a successful build".into());
        }
        found.filter(|p| p.is_absolute()).ok_or_else(|| {
            format!(
                "Cargo returned no executable for {} / {}",
                self.package, self.bin
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bin() -> Binary {
        let bins=binaries(br#"{
            "workspace_default_members":["p"],
            "packages":[{"id":"p","name":"ctrl","features":{"can":[],"debug":["can"]},
              "targets":[{"name":"app","kind":["example"]},{"name":"app","kind":["bin"],"required-features":["can"]}]}]
        }"#).unwrap();
        assert_eq!(bins.len(), 1);
        bins.into_iter().next().unwrap()
    }

    #[test]
    fn discovery_keeps_feature_gates_and_argument_boundaries() {
        let b = bin();
        assert!(b.default_member);
        assert_eq!(b.features, ["can", "debug"]);
        assert_eq!(b.required_features, ["can"]);
        let args = b.arguments(&Options {
            features: "can debug".into(),
            profile: "bench".into(),
            triple: "thumbv7em-none-eabihf".into(),
            locked: true,
            no_default_features: true,
        });
        assert_eq!(
            args,
            [
                "build",
                "--message-format=json-render-diagnostics",
                "--package=ctrl",
                "--bin=app",
                "--profile=bench",
                "--target=thumbv7em-none-eabihf",
                "--features=can debug",
                "--no-default-features",
                "--locked"
            ]
        );
    }

    #[test]
    fn require_one_exact_artifact_and_build_success_even_with_cached_outputs() {
        let b = bin();
        let path = std::env::temp_dir().join("custom profile/app");
        let mut message = json!({"reason":"compiler-artifact","package_id":"p","target":{"kind":["bin"],"name":"app"},"fresh":true,"executable":path});
        let hit = message.to_string();
        let end = r#"{"reason":"build-finished","success":true}"#;
        let mut misses = String::new();
        for (key, value) in [
            ("package_id", json!("other")),
            ("target", json!({"kind":["bin"],"name":"other"})),
            ("target", json!({"kind":["example"],"name":"app"})),
            ("executable", json!(null)),
        ] {
            let old = message[key].take();
            message[key] = value;
            misses.push_str(&format!("{message}\n"));
            message[key] = old;
        }
        assert_eq!(
            b.executable(format!("{misses}{hit}\n{end}").as_bytes())
                .unwrap(),
            path
        );
        assert!(b.executable(format!("{misses}{end}").as_bytes()).is_err());
        assert!(b.executable(hit.as_bytes()).is_err());
        assert!(
            b.executable(format!("{hit}\n{hit}\n{end}").as_bytes())
                .is_err()
        );
        assert!(
            b.executable(format!("{hit}\n{}", end.replace("true", "false")).as_bytes())
                .is_err()
        );
    }
}
