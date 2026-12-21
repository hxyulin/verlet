use rustix::process::geteuid;
use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::PathBuf,
};
use tokio::net::{UnixListener, UnixStream};
use uuid::Uuid;

fn directory() -> io::Result<PathBuf> {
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
