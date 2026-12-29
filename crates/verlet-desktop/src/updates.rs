//! Release discovery and opt-in staging. Only use URLs we construct ourselves.
#[cfg(feature = "native")]
mod download;
#[cfg(not(feature = "native"))]
#[path = "portable/download.rs"]
mod download;
use crate::{Desk, preferences::Policy};
use download::Progress;
pub use download::{Package, Source};
use semver::Version;
use serde::Deserialize;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed},
};

#[derive(Default)]
pub enum Download {
    #[default]
    Idle,
    Running {
        progress: Arc<Progress>,
        _task: rxui::Task,
    },
    Ready(PathBuf),
    Failed(String),
}

impl Download {
    pub fn cancel(&mut self) {
        if let Self::Running { progress, .. } = self {
            progress.cancelled.store(true, Relaxed);
        }
        *self = Self::Idle;
    }
}

impl Desk {
    pub fn checked_release(&mut self, version: Option<&Version>, cx: &mut rxui::Cx<'_, Self>) {
        let unchanged = self
            .prefs
            .update()
            .and_then(|v| Version::parse(v).ok())
            .as_ref()
            == version;
        self.prefs.checked(version);
        if unchanged && matches!(self.download, Download::Running { .. }) {
            return;
        }
        self.stage_release(Source::GitHub, cx);
    }

    pub fn stage_release(&mut self, source: Source, cx: &mut rxui::Cx<'_, Self>) {
        self.download.cancel();
        if self.prefs.policy() != Policy::AutoDownload {
            return;
        }
        let (Some(package), Some(version), Some(folder)) = (
            Package::current(),
            self.prefs.update().and_then(|v| Version::parse(v).ok()),
            self.prefs.update_folder(),
        ) else {
            return;
        };
        let progress = Arc::new(Progress::default());
        let worker = progress.clone();
        let task = cx.spawn_blocking(
            move || download::download(&folder, package, &version, source, &worker),
            |app, result, cx| {
                cx.notify();
                app.download = match result.map_err(|e| e.to_string()).flatten() {
                    Ok(file) => Download::Ready(file),
                    Err(message) => Download::Failed(message),
                };
            },
        );
        self.download = Download::Running {
            progress,
            _task: task,
        };
    }
}

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES: &str = "https://github.com/hxyulin/verlet/releases";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
}

pub fn host() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        _ => "",
    }
}

fn newest(releases: Vec<Release>, current: &Version, host: &str) -> Option<Version> {
    releases
        .into_iter()
        .filter_map(|release| {
            let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
            if release.draft
                || !version.cmp_precedence(current).is_gt()
                || (current.pre.is_empty() && (release.prerelease || !version.pre.is_empty()))
            {
                return None;
            }
            // The host archive includes the desktop and is common to every release.
            let zip = format!("verlet-{version}-{host}.zip");
            release
                .assets
                .iter()
                .any(|a| a.name == zip && a.state == "uploaded" && a.size > 0)
                .then_some(version)
        })
        .max_by(Version::cmp_precedence)
}

#[cfg(not(feature = "native"))]
pub fn check() -> Result<Option<Version>, String> {
    Ok(None)
}

#[cfg(feature = "native")]
pub fn check() -> Result<Option<Version>, String> {
    let host = host();
    if host.is_empty() {
        return Err("No release builds for this platform.".into());
    }
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(web_time::Duration::from_secs(12)))
        .max_redirects(0)
        .build();
    let bytes = ureq::Agent::new_with_config(config)
        .get("https://api.github.com/repos/hxyulin/verlet/releases?per_page=100")
        .header(
            "User-Agent",
            concat!("verlet-desktop/", env!("CARGO_PKG_VERSION")),
        )
        .header("Accept", "application/vnd.github+json")
        .call()
        .and_then(|mut response| {
            response
                .body_mut()
                .with_config()
                .limit(8 * 1024 * 1024)
                .read_to_vec()
        })
        .map_err(|e| format!("Could not check GitHub releases. {e}"))?;
    let releases =
        serde_json::from_slice(&bytes).map_err(|e| format!("Invalid GitHub release list. {e}"))?;
    Ok(newest(
        releases,
        &Version::parse(CURRENT).expect("Cargo package version"),
        host,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(version: &str) -> Release {
        Release {
            tag_name: format!("v{version}"),
            draft: false,
            prerelease: version.contains('-'),
            assets: vec![Asset {
                name: format!("verlet-{version}-test.zip"),
                state: "uploaded".into(),
                size: 12,
            }],
        }
    }

    #[test]
    fn updates_follow_platform_channel_and_semantic_order() {
        let list = || {
            let mut draft = release("9.0.0");
            draft.draft = true;
            let mut other = release("8.0.0");
            other.assets[0].name = "verlet-8.0.0-other.zip".into();
            let mut partial = release("7.0.0");
            partial.assets[0].state = "starter".into();
            let mut marked = release("2.0.0");
            marked.prerelease = true;
            vec![
                release("1.0.2"),
                draft,
                other,
                release("1.0.10"),
                partial,
                marked,
                release("3.0.0-alpha.10"),
                release("3.0.0-alpha.2"),
                release("garbage"),
            ]
        };
        let next =
            |v: &str| newest(list(), &Version::parse(v).unwrap(), "test").map(|v| v.to_string());
        assert_eq!(next("1.0.0").as_deref(), Some("1.0.10"));
        assert_eq!(next("1.0.10"), None);
        assert_eq!(next("0.1.0-alpha").as_deref(), Some("3.0.0-alpha.10"));
        assert_eq!(next("3.0.0-alpha.10"), None);
    }

    #[test]
    #[ignore = "contacts GitHub"]
    fn github_release_list() {
        println!("Newer compatible version: {:?}", check().unwrap());
    }
}
