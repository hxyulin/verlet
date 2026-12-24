//! Stage a signed release for manual installation. Never execute the payload.
use super::{CURRENT, RELEASES};
use ring::signature;
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
};
use web_time::Duration;

const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_MANIFEST: u64 = 64 * 1024;
const SUMS: &str = "SHA256SUMS";
const SIGNATURE: &str = "SHA256SUMS.sig";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Package {
    MacArm,
    MacIntel,
    Windows,
    AppImage,
}

impl Package {
    pub fn current() -> Option<Self> {
        if option_env!("VERLET_DESKTOP_PACKAGE") != Some("standalone") {
            return None;
        }
        match super::host() {
            "aarch64-apple-darwin" => Some(Self::MacArm),
            "x86_64-apple-darwin" => Some(Self::MacIntel),
            "x86_64-pc-windows-msvc" => Some(Self::Windows),
            // The Debian package uses the same binary outside the AppImage runtime.
            "x86_64-unknown-linux-gnu" if std::env::var_os("APPIMAGE").is_some() => {
                Some(Self::AppImage)
            }
            _ => None,
        }
    }

    fn filename(self, version: &Version) -> String {
        let suffix = match self {
            Self::MacArm => "macOS-aarch64.dmg",
            Self::MacIntel => "macOS-x86_64.dmg",
            Self::Windows => "Windows-x86_64.exe",
            Self::AppImage => "Linux-x86_64.AppImage",
        };
        format!("Verlet-{version}-{suffix}")
    }
}

#[derive(Default)]
pub struct Progress {
    pub cancelled: AtomicBool,
    pub bytes: AtomicU64,
}

impl Progress {
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Relaxed) {
            return Err("Download cancelled.".into());
        }
        Ok(())
    }
}

fn public_key() -> Result<[u8; 32], String> {
    let pem = include_str!("../../release-key.pem");
    let der = data_encoding::BASE64
        .decode(pem.lines().nth(1).unwrap_or_default().as_bytes())
        .map_err(|_| "Invalid release key.")?;
    // Ed25519 SubjectPublicKeyInfo, followed by the raw 32-byte key used by ring.
    der.strip_prefix(&[0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 0x21, 0])
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| "Invalid release key.".into())
}

fn checksum(key: &[u8], manifest: &[u8], sig: &[u8], name: &str) -> Result<String, String> {
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(manifest, sig)
        .map_err(|_| "The release signature is invalid.")?;
    let mut found = None;
    for line in std::str::from_utf8(manifest)
        .map_err(|_| "Invalid checksum list.")?
        .lines()
    {
        let (hash, file) = line.split_once("  ").ok_or("Unexpected checksum format.")?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Invalid SHA-256 checksum.".into());
        }
        if file == name && found.replace(hash.to_ascii_lowercase()).is_some() {
            return Err(format!("Multiple checksums for {name}."));
        }
    }
    found.ok_or_else(|| format!("No signed checksum for {name}."))
}

fn allowed_redirect(url: &str) -> bool {
    [
        "https://release-assets.githubusercontent.com/",
        "https://objects.githubusercontent.com/",
    ]
    .iter()
    .any(|prefix| url.starts_with(prefix))
}

fn get(agent: &ureq::Agent, url: &str) -> Result<impl Read + use<>, String> {
    let request = |url: &str| {
        agent
            .get(url)
            .header(
                "User-Agent",
                concat!("verlet-desktop/", env!("CARGO_PKG_VERSION")),
            )
            .call()
            .map_err(|e| format!("GitHub download failed. {e}"))
    };
    let mut response = request(url)?;
    if response.status().is_redirection() {
        let next = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .filter(|v| allowed_redirect(v))
            .ok_or("Unexpected GitHub download redirect.")?;
        response = request(next)?;
    }
    if response.status() != 200 {
        return Err(format!(
            "Unexpected download response: {}",
            response.status()
        ));
    }
    Ok(response.into_body().into_reader())
}

fn small(reader: impl Read, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Release metadata is too large.".into());
    }
    Ok(bytes)
}

fn verify(
    mut input: impl Read,
    mut out: impl Write,
    expected: &str,
    progress: &Progress,
) -> Result<(), String> {
    let mut hash = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    let mut size = 0;
    loop {
        progress.check()?;
        let n = input.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > MAX_PACKAGE {
            return Err("Update exceeds 512 MiB.".into());
        }
        hash.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        progress.bytes.store(size, Relaxed);
    }
    if size == 0 || format!("{:x}", hash.finalize()) != expected {
        return Err("Package does not match the signed SHA-256 checksum.".into());
    }
    progress.check()
}

pub enum Source {
    Cache,
    GitHub,
}

pub fn download(
    folder: &Path,
    package: Package,
    version: &Version,
    source: Source,
    progress: &Progress,
) -> Result<PathBuf, String> {
    let current = Version::parse(CURRENT).expect("Cargo package version");
    if !version.cmp_precedence(&current).is_gt()
        || (current.pre.is_empty() && !version.pre.is_empty())
    {
        return Err("This version is outside the update channel.".into());
    }
    let name = package.filename(version);
    let base = format!("{RELEASES}/download/v{version}");
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(180)))
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .build(),
    );
    stage(folder, &name, &public_key()?, progress, |file| {
        if matches!(source, Source::Cache) {
            return Err("No verified download is available. Retry to download it.".into());
        }
        get(&agent, &format!("{base}/{file}")).map_err(|e| format!("{file}: {e}"))
    })
}

fn stage<R: Read>(
    folder: &Path,
    name: &str,
    key: &[u8],
    progress: &Progress,
    mut fetch: impl FnMut(&str) -> Result<R, String>,
) -> Result<PathBuf, String> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    let disk = |e: io::Error| format!("Cannot stage update in {}. {e}", folder.display());
    builder.recursive(true).create(folder).map_err(disk)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(folder.join("lock"))
        .map_err(disk)?;
    lock.try_lock()
        .map_err(|e| format!("Cannot lock the update folder. {e}"))?;

    progress.check()?;
    // The lock excludes other writers. Reclaim only our abandoned staging
    // directories, for example after the user quit during a transfer.
    for entry in fs::read_dir(folder).map_err(disk)? {
        let entry = entry.map_err(disk)?;
        if entry.file_name().to_string_lossy().starts_with(".partial-")
            && entry.file_type().map_err(disk)?.is_dir()
        {
            fs::remove_dir_all(entry.path()).map_err(disk)?;
        }
    }

    // Never trust yesterday's verification or a file placed in the cache by hand.
    let ready = folder.join("ready");
    let package = ready.join(name);
    if package.is_file() {
        let cached = || -> Result<(), String> {
            let sums = small(File::open(ready.join(SUMS)).map_err(disk)?, MAX_MANIFEST)?;
            let sig = small(File::open(ready.join(SIGNATURE)).map_err(disk)?, 64)?;
            let expected = checksum(key, &sums, &sig, name)?;
            verify(
                File::open(&package).map_err(disk)?,
                io::sink(),
                &expected,
                progress,
            )
        };
        if cached().is_ok() {
            return Ok(package);
        }
    }
    progress.check()?;
    let sums = small(fetch(SUMS)?, MAX_MANIFEST)?;
    progress.check()?;
    let sig = small(fetch(SIGNATURE)?, 64)?;
    let expected = checksum(key, &sums, &sig, name)?;
    progress.check()?;
    let tmp = tempfile::Builder::new()
        .prefix(".partial-")
        .tempdir_in(folder)
        .map_err(disk)?;
    fs::write(tmp.path().join(SUMS), sums).map_err(disk)?;
    fs::write(tmp.path().join(SIGNATURE), sig).map_err(disk)?;
    let file = File::create(tmp.path().join(name)).map_err(disk)?;
    verify(fetch(name)?, &file, &expected, progress)?;
    file.sync_all().map_err(disk)?;
    drop(file);
    progress.check()?;
    // Keep the last verified download available if publishing this one fails.
    let previous = tmp.path().with_extension("previous");
    let replacing = ready.exists();
    if replacing {
        fs::rename(&ready, &previous).map_err(disk)?;
    }
    if let Err(e) = fs::rename(tmp.path(), &ready) {
        if replacing {
            fs::rename(&previous, &ready).map_err(disk)?;
        }
        return Err(disk(e));
    }
    if replacing {
        let _ = fs::remove_dir_all(previous);
    }
    Ok(package)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn signer() -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[42; 32]).unwrap()
    }

    #[test]
    #[ignore = "contacts GitHub"]
    fn github_release_redirect() {
        let agent = ureq::Agent::new_with_config(
            ureq::Agent::config_builder()
                .https_only(true)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(30)))
                .build(),
        );
        let url = format!("{RELEASES}/download/v0.1.0-alpha/{SUMS}");
        let manifest = small(get(&agent, &url).unwrap(), MAX_MANIFEST).unwrap();
        assert!(
            String::from_utf8(manifest)
                .unwrap()
                .contains("verlet-0.1.0-alpha-aarch64-apple-darwin.zip")
        );
    }

    #[test]
    fn pinned_key_is_ed25519_and_asset_names_match_the_workflow() {
        assert_eq!(public_key().unwrap().len(), 32);
        let version = Version::parse("0.1.0-alpha.3").unwrap();
        for (package, suffix) in [
            (Package::MacArm, "macOS-aarch64.dmg"),
            (Package::MacIntel, "macOS-x86_64.dmg"),
            (Package::Windows, "Windows-x86_64.exe"),
            (Package::AppImage, "Linux-x86_64.AppImage"),
        ] {
            assert_eq!(
                package.filename(&version),
                format!("Verlet-0.1.0-alpha.3-{suffix}")
            );
        }
        assert!(allowed_redirect(
            "https://release-assets.githubusercontent.com/github-production-release-asset/1"
        ));
        for url in [
            "http://objects.githubusercontent.com/asset",
            "https://objects.githubusercontent.com@elsewhere.invalid/x",
            "https://release-assets.githubusercontent.com.evil.invalid/asset",
            "file:///tmp/asset",
        ] {
            assert!(!allowed_redirect(url));
        }
    }

    #[test]
    fn signature_covers_exact_bytes_and_requires_one_matching_entry() {
        let pair = signer();
        let key = pair.public_key().as_ref();
        let line = format!("{:x}  ok.dmg\n", Sha256::digest(b"test"));
        let manifest = line.as_bytes();
        let sig = pair.sign(manifest);
        assert!(checksum(key, manifest, sig.as_ref(), "ok.dmg").is_ok());
        assert!(checksum(&public_key().unwrap(), manifest, sig.as_ref(), "ok.dmg").is_err());
        assert!(checksum(key, line.trim_end().as_bytes(), sig.as_ref(), "ok.dmg").is_err());
        assert!(checksum(key, manifest, sig.as_ref(), "other.dmg").is_err());
        let both = line.repeat(2);
        assert!(
            checksum(
                key,
                both.as_bytes(),
                pair.sign(both.as_bytes()).as_ref(),
                "ok.dmg"
            )
            .is_err()
        );
        assert!(small(&b"too large"[..], 3).is_err());
    }

    #[test]
    fn verify_before_publishing_and_recheck_the_cache_offline() {
        let dir = tempfile::tempdir().unwrap();
        let pair = signer();
        let payload = vec![27; 220000];
        let sums = format!("{:x}  file.dmg\n", Sha256::digest(&payload));
        let sig = pair.sign(sums.as_bytes());
        let progress = Progress::default();
        let run = |body: &[u8]| {
            stage(
                dir.path(),
                "file.dmg",
                pair.public_key().as_ref(),
                &progress,
                |file| {
                    Ok(match file {
                        SUMS => sums.as_bytes(),
                        SIGNATURE => sig.as_ref(),
                        "file.dmg" => body,
                        _ => panic!("unexpected request"),
                    })
                },
            )
        };
        assert!(run(&payload[..32]).is_err());
        assert!(!dir.path().join("ready").exists());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1); // lock only
        let path = run(&payload).unwrap();
        assert_eq!(fs::read(&path).unwrap(), payload);
        assert_eq!(progress.bytes.load(Relaxed), payload.len() as u64);
        let offline = || {
            stage::<io::Empty>(
                dir.path(),
                "file.dmg",
                pair.public_key().as_ref(),
                &progress,
                |_| Err("offline".into()),
            )
        };
        assert_eq!(offline().unwrap(), path);
        fs::write(&path, b"changed").unwrap();
        assert!(offline().is_err());
        assert_eq!(run(&payload).unwrap(), path);
        assert_eq!(fs::read(&path).unwrap(), payload);
    }

    #[test]
    fn cancelled_or_busy_download_never_publishes_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let pair = signer();
        let progress = Progress::default();
        let lock = File::create(dir.path().join("lock")).unwrap();
        lock.lock().unwrap();
        let key = pair.public_key().as_ref();
        assert!(
            stage::<io::Empty>(dir.path(), "file", key, &progress, |_| panic!("busy")).is_err()
        );
        drop(lock);
        let sums = format!("{:x}  file\n", Sha256::digest(b"data"));
        let sig = pair.sign(sums.as_bytes());
        let result = stage(dir.path(), "file", key, &progress, |file| {
            Ok(match file {
                SUMS => sums.as_bytes(),
                SIGNATURE => sig.as_ref(),
                _ => {
                    progress.cancelled.store(true, Relaxed);
                    b"data"
                }
            })
        });
        assert!(result.unwrap_err().contains("cancelled"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
