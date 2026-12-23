//! User-local desktop state. A workspace cannot change these choices.
use crate::Desk;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
    Contrast,
}

impl Appearance {
    pub fn mode(self) -> Option<rxui::ThemeMode> {
        use rxui::ThemeMode;
        Some(match self {
            Self::System => ThemeMode::System,
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::Contrast => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Kind {
    Workspace,
    Recording,
    Experiment,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Recent {
    pub path: PathBuf,
    pub kind: Kind,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    version: u32,
    pub appearance: Appearance,
    pub manual_rtt: bool,
    pub guided: bool,
    pub remember: bool,
    pub recent: Vec<Recent>,
    pub notify: bool,
    checked: Option<u64>,
    available: Option<String>,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    pub error: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: 1,
            appearance: Appearance::System,
            manual_rtt: false,
            guided: false,
            remember: true,
            recent: Vec::new(),
            notify: true,
            checked: None,
            available: None,
            path: None,
            error: None,
        }
    }
}

fn config_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    let base = std::env::home_dir()?.join("Library/Application Support/Verlet");
    #[cfg(windows)]
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Verlet");
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|p| p.join(".config")))?
        .join("verlet");
    Some(base.join("desktop.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Preferences {
    pub fn load() -> Self {
        match config_path() {
            Some(path) => Self::read(path),
            None => Self {
                error: Some("Cannot find the settings folder.".into()),
                ..Self::default()
            },
        }
    }

    fn read(path: PathBuf) -> Self {
        let read = || -> io::Result<Self> {
            let mut prefs: Self = match fs::read(&path) {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => Self::default(),
                Err(e) => return Err(e),
            };
            if prefs.version != 1 {
                return Err(io::Error::other("unsupported settings version"));
            }
            prefs.recent.truncate(if prefs.remember { 10 } else { 0 });
            prefs.path = Some(path.clone());
            Ok(prefs)
        };
        read().unwrap_or_else(|e| Self {
            error: Some(format!(
                "Cannot read {}. Changes are temporary. {e}",
                path.display()
            )),
            ..Self::default()
        })
    }

    pub fn save(&mut self) {
        let Some(path) = &self.path else { return };
        let write = || -> io::Result<()> {
            let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            fs::create_dir_all(dir)?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer_pretty(&mut tmp, self)?;
            tmp.persist(path)?;
            Ok(())
        };
        self.error = write()
            .err()
            .map(|e| format!("Cannot save {}. {e}", path.display()));
    }

    pub fn skip(&mut self) {
        if !self.guided {
            self.guided = true;
            self.save();
        }
    }

    pub fn record(&mut self, path: &Path, kind: Kind) {
        if !self.remember {
            return;
        }
        let Ok(path) = std::path::absolute(path) else {
            return;
        };
        if path.to_str().is_none() {
            return;
        }
        self.recent.retain(|r| r.path != path);
        self.recent.insert(0, Recent { path, kind });
        self.recent.truncate(10);
        self.save();
    }

    pub fn set_remember(&mut self, remember: bool) {
        self.remember = remember;
        if !remember {
            self.recent.clear();
        }
        self.save();
    }

    fn due(&self, time: u64) -> bool {
        self.notify
            && self.guided
            && self.error.is_none()
            && self
                .checked
                .is_none_or(|last| last > time || time - last >= 86400)
    }

    pub fn checked(&mut self, version: Option<&semver::Version>) {
        self.checked = Some(now());
        self.available = version.map(ToString::to_string);
        self.save();
    }

    pub fn update(&self) -> Option<&str> {
        let version = self.available.as_deref()?;
        let offered = semver::Version::parse(version).ok()?;
        let current = semver::Version::parse(crate::updates::CURRENT).ok()?;
        (self.notify
            && offered.cmp_precedence(&current).is_gt()
            && (!current.pre.is_empty() || offered.pre.is_empty()))
        .then_some(version)
    }
}

impl Desk {
    pub fn on_home(&self) -> bool {
        self.home
            || (self.tabs.is_empty()
                && self.media.selected.is_none()
                && self.dashboard.offline.is_none())
    }

    pub fn enter_tab(&mut self) {
        self.home = false;
        self.prefs.skip();
    }

    pub fn startup_check(&mut self, cx: &mut rxui::Context<'_, Self>) {
        if !self.prefs.due(now()) {
            return;
        }
        self.prefs.checked = Some(now());
        self.prefs.save();
        if self.prefs.error.is_some() {
            return;
        }
        self.update_check = Some(cx.spawn_blocking(crate::updates::check, |app, result, _| {
            app.update_check = None;
            if app.prefs.notify
                && let Ok(Ok(version)) = result
            {
                app.prefs.checked(version.as_ref());
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remember_only_ten_unique_files_and_forget_on_opt_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        let mut p = Preferences::read(path.clone());
        for i in 0..12 {
            p.record(&dir.path().join(format!("{i}.mcap")), Kind::Recording);
        }
        let first = dir.path().join("7.mcap");
        p.record(&first, Kind::Recording);
        p.appearance = Appearance::Contrast;
        p.skip();
        let mut p = Preferences::read(path.clone());
        assert_eq!(p.recent.len(), 10);
        assert_eq!(p.recent[0].path, first);
        assert_eq!(p.recent[9].path, dir.path().join("2.mcap"));
        assert_eq!(p.appearance, Appearance::Contrast);
        p.set_remember(false);
        p.record(&first, Kind::Recording);
        let p = Preferences::read(path);
        assert!(!p.remember && p.recent.is_empty() && p.guided);
    }

    #[test]
    fn preserve_unreadable_or_future_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        for data in ["{", r#"{"version":2}"#] {
            fs::write(&path, data).unwrap();
            let mut p = Preferences::read(path.clone());
            assert!(p.error.is_some());
            p.skip();
            assert!(!p.due(42));
            assert_eq!(fs::read_to_string(&path).unwrap(), data);
        }
    }

    #[test]
    fn notify_only_after_onboarding_and_once_a_day() {
        let mut p = Preferences::default();
        assert!(!p.due(1));
        p.skip();
        assert!(p.due(1));
        p.checked = Some(10);
        assert!(!p.due(86409));
        assert!(p.due(86410));
        p.notify = false;
        assert!(!p.due(86410));
    }
}
