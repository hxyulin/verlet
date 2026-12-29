use rustix::process::geteuid;
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::PathBuf,
};
use tokio::net::{UnixListener, UnixStream};
use uuid::Uuid;

pub(crate) fn directory() -> io::Result<PathBuf> {
    let uid = geteuid().as_raw();
    // Short, stable path even when the GUI and shell have different TMPDIRs.
    let path = PathBuf::from(format!("/tmp/verlet-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(path)
}

fn checked(stream: UnixStream) -> io::Result<UnixStream> {
    if stream.peer_cred()?.uid() != geteuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(stream)
}

pub fn instances() -> io::Result<Vec<Uuid>> {
    let mut ids = vec![];
    for item in fs::read_dir(directory()?)? {
        let name = item?.file_name();
        if let Some(id) = name.to_str().and_then(|n| n.parse::<Uuid>().ok()) {
            ids.push(id);
        }
    }
    Ok(ids)
}

pub async fn connect(id: Uuid) -> io::Result<UnixStream> {
    checked(UnixStream::connect(directory()?.join(id.to_string())).await?)
}

pub struct Listener {
    socket: UnixListener,
    path: PathBuf,
    ino: u64,
}

impl Listener {
    pub fn bind() -> io::Result<Self> {
        let path = directory()?.join(Uuid::new_v4().to_string());
        let socket = UnixListener::bind(&path)?;
        let ino = path.symlink_metadata()?.ino();
        Ok(Self { socket, path, ino })
    }
    pub async fn accept(&mut self) -> io::Result<UnixStream> {
        checked(self.socket.accept().await?.0)
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.ino() == self.ino)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub(crate) fn named(name: &str) -> io::Result<PathBuf> {
    // A UUID would be listed as a desktop. Anything else stays out of discovery.
    let plain = !name.is_empty()
        && name.len() <= 48
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    if !plain || name.parse::<Uuid>().is_ok() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(directory()?.join(name))
}

/// Connect to a fixed endpoint in the per-user directory, with the same
/// directory and peer checks as a desktop socket.
pub async fn connect_endpoint(name: &str) -> io::Result<UnixStream> {
    checked(UnixStream::connect(named(name)?).await?)
}

/// The single listener for one fixed name. A lock file beside the socket
/// decides between two starters and lets the winner replace a stale socket.
pub struct Endpoint {
    // Rust drops fields in declaration order. Unlink the socket before
    // another starter can acquire the name, even on an early return.
    listener: Listener,
    _lock: EndpointLock,
}

struct EndpointLock {
    path: PathBuf,
    _held: fs::File,
}

impl Drop for EndpointLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Endpoint {
    /// Returns `AddrInUse` while another process holds this name.
    pub fn bind(name: &str) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let path = named(name)?;
        let lock = path.with_extension("lock");
        let held = loop {
            let file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&lock)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => return Err(io::ErrorKind::AddrInUse.into()),
                Err(fs::TryLockError::Error(e)) => return Err(e),
            }
            // The previous holder removes the file as it exits. A lock on
            // that removed file excludes nobody, so take the current one.
            if fs::metadata(&lock).is_ok_and(|m| m.ino() == file.metadata().map_or(0, |f| f.ino()))
            {
                break file;
            }
        };
        let lock = EndpointLock {
            path: lock,
            _held: held,
        };
        match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let socket = UnixListener::bind(&path)?;
        let ino = path.symlink_metadata()?.ino();
        Ok(Self {
            listener: Listener { socket, path, ino },
            _lock: lock,
        })
    }

    pub async fn accept(&mut self) -> io::Result<UnixStream> {
        self.listener.accept().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn releasing_a_name_preserves_a_replaced_socket() {
        let name = format!("test-{}", Uuid::new_v4());
        let endpoint = Endpoint::bind(&name).unwrap();
        let path = named(&name).unwrap();
        let lock = path.with_extension("lock");
        assert!(matches!(Endpoint::bind(&name), Err(e) if e.kind() == io::ErrorKind::AddrInUse));
        fs::remove_file(&path).unwrap();
        let replacement = UnixListener::bind(&path).unwrap();
        drop(endpoint);
        assert!(!lock.exists());
        assert!(connect_endpoint(&name).await.is_ok());
        drop(replacement);
        let next = Endpoint::bind(&name).unwrap();
        assert!(connect_endpoint(&name).await.is_ok());
        drop(next);
        assert!(!path.exists() && !lock.exists());
    }
}
