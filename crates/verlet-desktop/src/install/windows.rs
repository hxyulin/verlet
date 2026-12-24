use super::*;
use windows_registry::{CURRENT_USER, Type};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE,
};

pub(super) type Identity = String;

pub(super) fn scan() -> io::Result<Scan> {
    let Some(hash) = option_env!("VERLET_CLI_SHA256") else {
        return Ok(Scan::Unbundled);
    };
    let local = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("Missing local application data folder."))?;
    Layout {
        destination: local.join(r"Programs\Verlet\bin\verlet.exe"),
        receipt: local.join(r"Verlet\cli.json"),
        source: hash.to_owned(),
    }
    .inspect()
}

pub(super) fn matches(path: &Path, expected: &Identity) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
        && fs::File::open(path).and_then(digest).as_ref().ok() == Some(expected)
}

#[cfg(verlet_bundled_cli)]
fn payload() -> impl io::Read {
    flate2::read::GzDecoder::new(&include_bytes!(concat!(env!("OUT_DIR"), "/verlet.gz"))[..])
}

#[cfg(verlet_bundled_cli)]
pub fn bundled_digest() -> io::Result<String> {
    digest(payload())
}

#[cfg(verlet_bundled_cli)]
pub(super) fn install(plan: &Plan) -> io::Result<()> {
    install_from(plan, payload())
}

#[cfg(any(test, verlet_bundled_cli))]
fn install_from(plan: &Plan, mut bytes: impl io::Read) -> io::Result<()> {
    let dest = plan.destination();
    let mut temp = NamedTempFile::new_in(directory(dest))?;
    io::copy(&mut bytes, &mut temp)?;
    if !matches(temp.path(), &plan.layout.source) {
        return Err(io::Error::other("Bundled CLI checksum mismatch."));
    }
    if plan.present {
        plan.prepare_overwrite()?;
        temp.persist(dest).map_err(|e| {
            io::Error::other(format!("Cannot replace the CLI. Close it and retry. {e}"))
        })?;
    } else {
        temp.persist_noclobber(dest)?;
    }
    Ok(())
}

#[cfg(not(verlet_bundled_cli))]
pub(super) fn install(_: &Plan) -> io::Result<()> {
    Err(io::Error::other("No bundled CLI."))
}

fn user_path() -> io::Result<(String, Type)> {
    let key = CURRENT_USER.open("Environment")?;
    match optional(key.get_value("Path").map_err(Into::into))? {
        Some(value) => {
            let ty = value.ty();
            Ok((String::try_from(value)?, ty))
        }
        None => Ok((String::new(), Type::ExpandString)),
    }
}

pub(super) fn on_path(dir: &Path) -> io::Result<bool> {
    Ok(env::split_paths(&user_path()?.0).any(|entry| same(dir, &entry)))
}

pub(super) fn change_path(dir: &Path, add: bool) -> io::Result<bool> {
    let (path, ty) = user_path()?;
    let dir = dir
        .to_str()
        .filter(|d| !d.contains([';', '%']))
        .ok_or_else(|| io::Error::other("Cannot represent the folder in PATH."))?;
    let Some(new) = super::edit_path(&path, dir, add) else {
        return Ok(false);
    };
    let key = CURRENT_USER.options().read().write().open("Environment")?;
    if user_path()? != (path, ty) {
        return Err(io::Error::other("PATH changed. Try again."));
    }
    if new.is_empty() {
        key.remove_value("Path")?;
    } else if ty == Type::ExpandString {
        key.set_expand_string("Path", new)?;
    } else {
        key.set_string("Path", new)?;
    }
    // SAFETY: the UTF-16 string remains valid for this synchronous broadcast.
    // No result pointer is required. Slow listeners cannot block the UI.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            windows_sys::w!("Environment") as isize,
            SMTO_ABORTIFHUNG,
            500,
            std::ptr::null_mut(),
        );
    }
    Ok(true)
}

#[test]
fn failed_replacement_preserves_installed_command() {
    use std::os::windows::fs::OpenOptionsExt;

    let root = tempfile::tempdir().unwrap();
    let layout = Layout {
        destination: root.path().join("verlet.exe"),
        receipt: root.path().join("cli.json"),
        source: digest(&b"new"[..]).unwrap(),
    };
    let dest = &layout.destination;
    fs::write(dest, "old").unwrap();
    layout
        .save(&Receipt {
            destination: dest.clone(),
            identity: digest(&b"old"[..]).unwrap(),
            added_path: false,
        })
        .unwrap();
    let Scan::Ready(plan) = layout.scan([], false).unwrap() else {
        panic!()
    };
    assert!(install_from(&plan, &b"corrupt"[..]).is_err());
    // Allow the checksum read, but deny the rename while the CLI is in use.
    let open = fs::File::options()
        .read(true)
        .share_mode(1)
        .open(dest)
        .unwrap();
    assert!(install_from(&plan, &b"new"[..]).is_err());
    assert_eq!(fs::read(dest).unwrap(), b"old");
    drop(open);
    install_from(&plan, &b"new"[..]).unwrap();
    assert_eq!(fs::read(dest).unwrap(), b"new");
    fs::remove_file(&layout.receipt).unwrap();
    fs::write(dest, "unmanaged").unwrap();
    let Scan::Ready(replace) = layout.scan([], false).unwrap() else {
        panic!()
    };
    assert!(install_from(&replace, &b"corrupt"[..]).is_err());
    assert!(!replace.backup().unwrap().exists());
    install_from(&replace, &b"new"[..]).unwrap();
    assert_eq!(fs::read(dest).unwrap(), b"new");
    assert_eq!(fs::read(replace.backup().unwrap()).unwrap(), b"unmanaged");
}
