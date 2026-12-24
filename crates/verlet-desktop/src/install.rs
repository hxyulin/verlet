//! A user-scoped CLI install. The receipt identifies our file, never a path to write to.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[cfg(unix)]
mod mac;
#[cfg(unix)]
use mac as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(all(windows, verlet_bundled_cli))]
pub use windows::bundled_digest;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Receipt {
    destination: PathBuf,
    identity: platform::Identity,
    added_path: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Layout {
    destination: PathBuf,
    receipt: PathBuf,
    source: platform::Identity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scan {
    Unbundled,
    Adjacent(PathBuf),
    #[cfg(unix)]
    MoveApp,
    Conflict(PathBuf),
    Ready(Plan),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    layout: Layout,
    receipt: Option<Receipt>,
    replacement: Option<Box<Replacement>>,
    pub present: bool,
    pub on_path: bool,
}

#[derive(Clone, Copy)]
pub enum Action {
    Install { add_path: bool },
    Replace { add_path: bool },
    Remove,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Replacement {
    original: Original,
    backup: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Original {
    File(String),
    #[cfg(unix)]
    Link(PathBuf),
}

fn digest(mut reader: impl io::Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut reader, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

impl Replacement {
    fn inspect(dest: &Path) -> io::Result<Option<Self>> {
        let kind = dest.symlink_metadata()?.file_type();
        let original = match kind {
            k if k.is_file() => Original::File(digest(fs::File::open(dest)?)?),
            #[cfg(unix)]
            k if k.is_symlink() => Original::Link(fs::read_link(dest)?),
            _ => return Ok(None),
        };
        let mut backup = dest.with_added_extension("previous");
        let mut n = 1;
        while optional(backup.symlink_metadata())?.is_some() {
            backup = dest.with_added_extension(format!("previous.{n}"));
            n += 1;
        }
        Ok(Some(Self { original, backup }))
    }

    // Both operations fail if someone claimed the backup name since review.
    // Keep relative links beside the original so their target stays the same.
    #[cfg(any(unix, test, verlet_bundled_cli))]
    fn preserve(&self, dest: &Path) -> io::Result<()> {
        match &self.original {
            Original::File(_) => fs::hard_link(dest, &self.backup),
            #[cfg(unix)]
            Original::Link(target) => std::os::unix::fs::symlink(target, &self.backup),
        }
        .map_err(|e| io::Error::other(format!("Could not back up {}. {e}", dest.display())))
    }
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn directory(file: &Path) -> &Path {
    file.parent().expect("absolute CLI or receipt path")
}

fn same(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    return a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
    #[cfg(unix)]
    return a == b;
}

impl Layout {
    fn scan(&self, paths: impl IntoIterator<Item = PathBuf>, user_path: bool) -> io::Result<Scan> {
        let dest = &self.destination;
        let mut on_path = user_path;
        for dir in paths {
            let candidate = dir.join(dest.file_name().unwrap());
            #[cfg(windows)]
            for ext in ["com", "bat", "cmd", "ps1"] {
                let other = candidate.with_extension(ext);
                if other.is_file() {
                    return Ok(Scan::Conflict(other));
                }
            }
            if same(&dir, directory(dest)) {
                on_path = true;
                if dest.is_file() {
                    break;
                }
                continue;
            }
            if candidate.is_file() {
                return Ok(Scan::Conflict(candidate));
            }
        }
        let receipt: Option<Receipt> = optional(fs::read(&self.receipt))?
            .map(|bytes| serde_json::from_slice(&bytes))
            .transpose()
            .map_err(io::Error::other)?;
        let present = optional(dest.symlink_metadata())?.is_some();
        if receipt.as_ref().is_some_and(|r| r.destination != *dest) {
            return Ok(Scan::Conflict(dest.clone()));
        }
        let replacement = if present
            && !receipt
                .as_ref()
                .is_some_and(|r| platform::matches(dest, &r.identity))
        {
            let Some(replacement) = Replacement::inspect(dest)? else {
                return Ok(Scan::Conflict(dest.clone()));
            };
            Some(Box::new(replacement))
        } else {
            None
        };
        Ok(Scan::Ready(Plan {
            layout: self.clone(),
            receipt,
            replacement,
            present,
            on_path,
        }))
    }

    fn inspect(&self) -> io::Result<Scan> {
        let paths = env::var_os("PATH").unwrap_or_default();
        self.scan(
            env::split_paths(&paths),
            platform::on_path(directory(&self.destination))?,
        )
    }

    fn save(&self, receipt: &Receipt) -> io::Result<()> {
        let mut temp = NamedTempFile::new_in(directory(&self.receipt))?;
        temp.write_all(&serde_json::to_vec(receipt)?)?;
        temp.persist(&self.receipt)?;
        Ok(())
    }
}

impl Plan {
    pub fn destination(&self) -> &Path {
        &self.layout.destination
    }
    #[cfg(unix)]
    pub fn helper(&self) -> &Path {
        &self.layout.source
    }
    pub fn current(&self) -> bool {
        self.present
            && self.replacement.is_none()
            && self
                .receipt
                .as_ref()
                .is_some_and(|r| r.identity == self.layout.source)
    }
    pub fn managed(&self) -> bool {
        self.receipt.is_some() && self.replacement.is_none()
    }
    pub fn backup(&self) -> Option<&Path> {
        self.replacement.as_ref().map(|r| r.backup.as_path())
    }
    pub fn added_path(&self) -> bool {
        self.receipt.as_ref().is_some_and(|r| r.added_path)
    }

    // Called after staging the new command, just before the atomic rename.
    #[cfg(any(unix, test, verlet_bundled_cli))]
    fn prepare_overwrite(&self) -> io::Result<()> {
        let dest = self.destination();
        if let Some(replacement) = &self.replacement {
            if Replacement::inspect(dest)?.as_ref() != Some(replacement) {
                return Err(io::Error::other(
                    "The command or backup changed. Check again.",
                ));
            }
            replacement.preserve(dest)
        } else if self
            .receipt
            .as_ref()
            .is_some_and(|r| platform::matches(dest, &r.identity))
        {
            Ok(())
        } else {
            Err(io::Error::other("The installed command changed."))
        }
    }

    pub fn apply(&self, action: Action) -> io::Result<Scan> {
        if matches!(action, Action::Replace { .. }) != self.replacement.is_some() {
            return Err(io::Error::other(
                "Review the existing command before replacing it.",
            ));
        }
        let layout = &self.layout;
        let dest = self.destination();
        let data = directory(&layout.receipt);
        fs::create_dir_all(data)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(data.join("cli.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        if layout.inspect()? != Scan::Ready(self.clone()) {
            return Err(io::Error::other(
                "The CLI changed. Check its location again.",
            ));
        }
        match action {
            Action::Install { add_path } | Action::Replace { add_path } => {
                let mut receipt = Receipt {
                    destination: dest.to_owned(),
                    identity: layout.source.clone(),
                    added_path: self.added_path(),
                };
                if !self.current() {
                    fs::create_dir_all(directory(dest))?;
                    platform::install(self)?;
                    layout.save(&receipt).map_err(|e| {
                        io::Error::other(format!(
                            "Command installed, but could not save its receipt. {e}"
                        ))
                    })?;
                }
                if add_path
                    && !self.on_path
                    && platform::change_path(directory(dest), true).map_err(|e| {
                        io::Error::other(format!("Command installed. Could not add to PATH. {e}"))
                    })?
                {
                    receipt.added_path = true;
                    layout.save(&receipt)?;
                }
            }
            Action::Remove => {
                if !self.managed() {
                    return Err(io::Error::other("No managed command to remove."));
                }
                if self.present {
                    fs::remove_file(dest).map_err(|e| {
                        io::Error::other(format!("Cannot remove the CLI. Close it and retry. {e}"))
                    })?;
                }
                if self.added_path() {
                    platform::change_path(directory(dest), false).map_err(|e| {
                        io::Error::other(format!(
                            "Command removed. Could not remove the PATH entry. {e}"
                        ))
                    })?;
                }
                fs::remove_file(&layout.receipt)?;
            }
        }
        layout.inspect()
    }
}

pub fn scan() -> io::Result<Scan> {
    match platform::scan()? {
        Scan::Unbundled => Ok(nearby_command(&env::current_exe()?)),
        scan => Ok(scan),
    }
}

// Host ZIPs put the CLI beside the desktop. A neighbour is informational
// only. Never run it, create a receipt for it or offer to remove it.
fn nearby_command(desktop: &Path) -> Scan {
    let cli = desktop.with_file_name(format!("verlet{}", env::consts::EXE_SUFFIX));
    if cli.is_file() {
        Scan::Adjacent(cli)
    } else {
        Scan::Unbundled
    }
}

// Keep unrelated entries verbatim, including expandable registry strings.
#[cfg(any(windows, test))]
fn edit_path(path: &str, dir: &str, add: bool) -> Option<String> {
    let mut entries: Vec<_> = path.split(';').collect();
    if add {
        if entries.iter().any(|entry| {
            entry
                .trim_matches('"')
                .trim_end_matches('\\')
                .eq_ignore_ascii_case(dir)
        }) {
            return None;
        }
        return Some(if path.is_empty() {
            dir.into()
        } else {
            format!("{path};{dir}")
        });
    }
    let pos = entries.iter().position(|entry| *entry == dir)?;
    entries.remove(pos);
    Some(entries.join(";"))
}

#[cfg(all(test, unix))]
pub(crate) fn test_plan(root: &Path) -> Plan {
    let layout = Layout {
        destination: root.join("user bin/verlet-test-command"),
        receipt: root.join("user data/cli.json"),
        source: root.join("Verlet.app/Contents/Helpers/verlet"),
    };
    fs::create_dir_all(directory(&layout.source)).unwrap();
    fs::write(&layout.source, "helper").unwrap();
    let Scan::Ready(plan) = layout.inspect().unwrap() else {
        panic!()
    };
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_zip_command_is_informational_only() {
        let temp = tempfile::tempdir().unwrap();
        let desktop = temp.path().join("Verlet tools/desktop");
        let cli = desktop.with_file_name(format!("verlet{}", env::consts::EXE_SUFFIX));
        assert_eq!(nearby_command(&desktop), Scan::Unbundled);
        fs::create_dir_all(&cli).unwrap();
        assert_eq!(nearby_command(&desktop), Scan::Unbundled);
        fs::remove_dir(&cli).unwrap();
        fs::write(&cli, "fixture").unwrap();
        assert_eq!(nearby_command(&desktop), Scan::Adjacent(cli));
    }

    #[test]
    fn windows_path_edits_preserve_variables_spelling_and_user_changes() {
        let dir = r"C:\User Data\Verlet\bin";
        let original = r#"%USERPROFILE%\bin;;"D:\my tools""#;
        let changed = edit_path(original, dir, true).unwrap();
        assert_eq!(changed, format!("{original};{dir}"));
        assert_eq!(edit_path(&changed, dir, true), None);
        assert_eq!(edit_path(&changed, dir, false).as_deref(), Some(original));
        let edited = r#""c:\USER DATA\Verlet\bin\""#;
        assert_eq!(edit_path(edited, dir, true), None);
        assert_eq!(edit_path(edited, dir, false), None);
        assert_eq!(edit_path("", dir, true).as_deref(), Some(dir));
        assert_eq!(edit_path(dir, dir, false).as_deref(), Some(""));
    }

    #[cfg(unix)]
    #[test]
    fn install_move_repair_remove_and_check_ownership() {
        let temp = tempfile::tempdir().unwrap();
        let plan = test_plan(temp.path());
        let dest = plan.destination();
        let install = Action::Install { add_path: false };
        let installed = plan.apply(install).unwrap();
        let Scan::Ready(current) = &installed else {
            panic!()
        };
        assert!(current.current());
        assert_eq!(fs::read_link(dest).unwrap(), plan.helper());
        assert_eq!(current.apply(install).unwrap(), installed);
        assert!(plan.apply(install).is_err(), "stale confirmation");

        let mut moved = plan.layout.clone();
        moved.source.set_file_name("new helper");
        fs::rename(plan.helper(), &moved.source).unwrap();
        let Scan::Ready(repair) = moved.inspect().unwrap() else {
            panic!()
        };
        assert!(repair.present && !repair.current());
        let Scan::Ready(repaired) = repair.apply(install).unwrap() else {
            panic!()
        };
        assert!(repaired.current());
        assert_eq!(fs::read_link(dest).unwrap(), moved.source);
        repaired.apply(Action::Remove).unwrap();
        assert!(!dest.is_symlink());
        assert!(moved.source.is_file());
        assert!(!moved.receipt.exists());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_foreign_commands_and_changes_after_review() {
        let temp = tempfile::tempdir().unwrap();
        let plan = test_plan(temp.path());
        let dest = plan.destination();
        let other = temp.path().join("cargo-bin");
        fs::create_dir(&other).unwrap();
        let file = other.join(dest.file_name().unwrap());
        fs::write(&file, "cargo").unwrap();
        assert_eq!(
            plan.layout.scan([other], false).unwrap(),
            Scan::Conflict(file.clone())
        );
        let install = Action::Install { add_path: false };
        let Scan::Ready(managed) = plan.apply(install).unwrap() else {
            panic!()
        };
        fs::remove_file(dest).unwrap();
        std::os::unix::fs::symlink(&file, dest).unwrap();
        assert!(managed.apply(Action::Remove).is_err());
        assert!(managed.apply(install).is_err());
        assert_eq!(fs::read_link(dest).unwrap(), file);
        fs::remove_file(dest).unwrap();
        fs::write(dest, "user").unwrap();
        let Scan::Ready(replacement) = plan.layout.inspect().unwrap() else {
            panic!()
        };
        assert!(!replacement.current() && !replacement.managed());
        assert!(replacement.apply(install).is_err());
        assert!(replacement.apply(Action::Remove).is_err());
        assert!(managed.apply(Action::Remove).is_err());
        assert_eq!(fs::read(dest).unwrap(), b"user");
    }

    #[cfg(unix)]
    #[test]
    fn replace_requires_review_and_preserves_previous_commands() {
        let temp = tempfile::tempdir().unwrap();
        let plan = test_plan(temp.path());
        let dest = plan.destination();
        fs::create_dir_all(directory(dest)).unwrap();
        fs::write(dest, "old").unwrap();
        let inspect = || {
            let Scan::Ready(review) = plan.layout.inspect().unwrap() else {
                panic!()
            };
            review
        };
        let replace = Action::Replace { add_path: false };
        let first = inspect();
        assert!(first.apply(Action::Install { add_path: false }).is_err());
        assert!(first.apply(Action::Remove).is_err());
        fs::write(dest, "new").unwrap();
        assert!(first.apply(replace).is_err());
        assert_eq!(fs::read(dest).unwrap(), b"new");
        let second = inspect();
        fs::write(second.backup().unwrap(), "keep").unwrap();
        assert!(second.apply(replace).is_err());
        let final_review = inspect();
        let Scan::Ready(installed) = final_review.apply(replace).unwrap() else {
            panic!()
        };
        assert!(installed.current());
        assert_eq!(fs::read_link(dest).unwrap(), plan.helper());
        assert!(installed.apply(replace).is_err());
        installed.apply(Action::Remove).unwrap();
        assert_eq!(fs::read(second.backup().unwrap()).unwrap(), b"keep");
        assert_eq!(fs::read(final_review.backup().unwrap()).unwrap(), b"new");
        fs::create_dir(dest).unwrap();
        assert_eq!(plan.layout.inspect().unwrap(), Scan::Conflict(dest.into()));
    }

    #[cfg(unix)]
    #[test]
    fn replacement_preserves_relative_links_without_writing_through_them() {
        let temp = tempfile::tempdir().unwrap();
        let plan = test_plan(temp.path());
        let dest = plan.destination();
        fs::create_dir_all(directory(dest)).unwrap();
        let other = directory(dest).join("other");
        fs::write(&other, "other CLI").unwrap();
        std::os::unix::fs::symlink("other", dest).unwrap();
        let Scan::Ready(review) = plan.layout.inspect().unwrap() else {
            panic!()
        };
        review.apply(Action::Replace { add_path: false }).unwrap();
        assert_eq!(fs::read_link(dest).unwrap(), plan.helper());
        assert_eq!(
            fs::read_link(review.backup().unwrap()).unwrap(),
            Path::new("other")
        );
        assert_eq!(fs::read(other).unwrap(), b"other CLI");
    }
}
