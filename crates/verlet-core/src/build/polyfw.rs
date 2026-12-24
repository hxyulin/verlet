//! Use PolyFW's versioned report. Never infer paths from Cargo conventions.
#[cfg(not(target_family = "wasm"))]
use super::{Capture, command, run};
use super::{Output, Plan};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
};

// PolyFW 0.6 can return only the OS error when it cannot spawn cargo metadata.
// Check the failed command's PATH without running a second tool.
#[cfg(not(target_family = "wasm"))]
pub(super) fn explain_missing_cargo(cmd: &Command, diagnostics: &mut String) {
    let Some((_, Some(path))) = cmd.get_envs().find(|(key, _)| *key == "PATH") else {
        return;
    };
    let dir = cmd.get_current_dir().unwrap_or(Path::new("."));
    let cargo = format!("cargo{}", env::consts::EXE_SUFFIX);
    if env::split_paths(path).any(|bin| dir.join(bin).join(&cargo).is_file()) {
        return;
    }
    if !diagnostics.is_empty() {
        diagnostics.push_str("\n\n");
    }
    diagnostics.push_str(
        "PolyFW started, but Cargo was not found on the build PATH. \
         Install Cargo or launch Verlet from a terminal where cargo works.\nPATH=",
    );
    diagnostics.push_str(&path.to_string_lossy());
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Polyfw {
    format_version: u32,
    pub firmwares: BTreeMap<String, Firmware>,
    pub saved_selection: Option<Selection>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Selection {
    pub firmware: String,
    pub profile: Option<String>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Firmware {
    pub description: Option<String>,
    pub chip: String,
    pub artifacts: BTreeMap<String, Image>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Image {
    pub path: PathBuf,
}

impl Polyfw {
    #[cfg(not(target_family = "wasm"))]
    pub fn discover(dir: &Path, cancel: &AtomicBool) -> Result<Self, String> {
        if !dir.join("polyfw.toml").is_file() {
            return Err(format!("No polyfw.toml in {}", dir.display()));
        }
        let mut cmd = command(dir, "plfw");
        cmd.args(["info", "--json=2"]);
        let (json, log) = run(cmd, cancel, Capture::Json).map_err(|e| {
            if e.starts_with("Cannot start") {
                format!("{e}\nInstall PolyFW with plfw info --json=2 support or check PATH.")
            } else {
                e
            }
        })?;
        Self::parse(&json).map_err(|e| format!("{e}\n{log}"))
    }

    #[cfg(not(target_family = "wasm"))]
    fn parse(json: &[u8]) -> Result<Self, String> {
        let project: Self = serde_json::from_slice(json)
            .map_err(|e| format!("Invalid plfw info --json=2 report: {e}"))?;
        if project.format_version != 2 {
            return Err(format!(
                "Unsupported PolyFW report version {}",
                project.format_version
            ));
        }
        if project.firmwares.is_empty() {
            return Err("PolyFW lists no firmware targets".into());
        }
        Ok(project)
    }

    pub fn plan(&self, dir: &Path, firmware: &str, profile: &str) -> Result<Plan, String> {
        let fw = self.firmwares.get(firmware).ok_or_else(|| {
            format!("Unknown PolyFW firmware {firmware:?}. Check the project list.")
        })?;
        let path = &fw
            .artifacts
            .get(profile)
            .ok_or_else(|| {
                format!(
                    "PolyFW reports no {profile:?} ELF for {firmware}. Available profiles: {}",
                    fw.artifacts.keys().cloned().collect::<Vec<_>>().join(", ")
                )
            })?
            .path;
        // Paths of a browser build have no prefix, so none counts as absolute there.
        let absolute = path.is_absolute() || (cfg!(target_family = "wasm") && path.has_root());
        if !absolute || firmware.starts_with('-') || profile.starts_with('-') {
            return Err("Invalid firmware, profile or output path from plfw info".into());
        }
        Ok(Plan {
            directory: dir.into(),
            argv: vec![
                "plfw".into(),
                "build".into(),
                firmware.into(),
                "--profile".into(),
                profile.into(),
                "--color=never".into(),
            ],
            environment: BTreeMap::new(),
            chip: Some(fw.chip.clone()),
            speed_khz: None,
            output: Output::Polyfw {
                firmware: firmware.into(),
                profile: profile.into(),
                path: path.clone(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_cargo_preserves_the_original_error_and_shows_the_child_path() {
        let mut cmd = Command::new("plfw");
        cmd.env("PATH", "missing-toolchain/bin");
        let mut error = "os error 2".to_owned();
        explain_missing_cargo(&cmd, &mut error);
        assert!(error.starts_with("os error 2\n\nPolyFW started, but Cargo was not found"));
        assert!(error.ends_with("PATH=missing-toolchain/bin"));
    }

    #[test]
    fn explicit_selection_uses_reported_path_even_before_first_build() {
        let dir = std::env::current_dir().unwrap();
        let path = dir.join("special target/gimbal");
        let mut report = serde_json::json!({"format_version":2,"saved_selection":{"firmware":"other","profile":"dev"},"firmwares":{
            "gimbal":{"chip":"STM32H723VGTx","artifacts":{"release":{"exists":false,"path":path}}}
        }});
        let fw = Polyfw::parse(report.to_string().as_bytes()).unwrap();
        let plan = fw.plan(&dir, "gimbal", "release").unwrap();
        assert_eq!(
            plan.argv,
            [
                "plfw",
                "build",
                "gimbal",
                "--profile",
                "release",
                "--color=never"
            ]
        );
        assert_eq!(plan.output(), Some(path.as_path()));
        assert!(fw.plan(&dir, "gimbal", "dev").is_err());
        assert!(fw.plan(&dir, "other", "dev").is_err());
        report["format_version"] = 3.into();
        assert!(Polyfw::parse(report.to_string().as_bytes()).is_err());
    }
}
