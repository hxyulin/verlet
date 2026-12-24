use super::*;
use std::os::unix::fs::symlink;

pub(super) type Identity = PathBuf;

pub(super) fn scan() -> io::Result<Scan> {
    if !cfg!(target_os = "macos") {
        return Ok(Scan::Unbundled);
    }
    let exe = env::current_exe()?;
    let contents = directory(directory(&exe));
    let source = contents.join("Helpers/verlet");
    if !exe.ends_with("Contents/MacOS/Verlet") || !source.is_file() {
        return Ok(Scan::Unbundled);
    }
    let home = PathBuf::from(env::var_os("HOME").ok_or_else(|| io::Error::other("Missing HOME"))?);
    if !home.is_absolute() {
        return Err(io::Error::other("HOME must be absolute."));
    }
    let app = directory(contents);
    if !app.starts_with("/Applications") && !app.starts_with(home.join("Applications")) {
        return Ok(Scan::MoveApp);
    }
    Layout {
        destination: home.join(".local/bin/verlet"),
        receipt: home.join("Library/Application Support/Verlet/cli.json"),
        source,
    }
    .inspect()
}

pub(super) fn matches(path: &Path, target: &Identity) -> bool {
    fs::read_link(path).as_ref().ok() == Some(target)
}

pub(super) fn install(plan: &Plan) -> io::Result<()> {
    let dest = plan.destination();
    if !plan.helper().is_file() {
        return Err(io::Error::other("Bundled CLI missing."));
    }
    if !plan.present {
        return symlink(plan.helper(), dest);
    }
    let temp = tempfile::tempdir_in(directory(dest))?;
    let link = temp.path().join("verlet");
    symlink(plan.helper(), &link)?;
    plan.prepare_overwrite()?;
    fs::rename(link, dest)
}

pub(super) fn on_path(_: &Path) -> io::Result<bool> {
    Ok(false)
}
pub(super) fn change_path(_: &Path, _: bool) -> io::Result<bool> {
    Ok(false)
}
