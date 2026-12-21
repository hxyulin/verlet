//! The registry contains only random IDs. Trust the pipe's security descriptor.
use std::{env, fs, io, mem, os::windows::io::AsRawHandle, path::PathBuf, ptr::null_mut};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_PIPE_BUSY, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SE_KERNEL_OBJECT,
        },
        EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES,
        TOKEN_GROUPS, TOKEN_QUERY, TOKEN_USER, TokenLogonSid, TokenUser,
    },
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

fn directory() -> io::Result<PathBuf> {
    let dir = PathBuf::from(env::var_os("LOCALAPPDATA").ok_or(io::ErrorKind::NotFound)?)
        .join("Verlet")
        .join("inspect");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn instances() -> io::Result<Vec<Uuid>> {
    let mut ids = vec![];
    for entry in fs::read_dir(directory()?)? {
        if let Some(id) = entry?
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<Uuid>().ok())
        {
            ids.push(id)
        }
    }
    Ok(ids)
}
fn name(id: Uuid) -> String {
    format!(r"\\.\pipe\verlet-{id}")
}

// Sid pointers borrow the aligned token buffer only for the duration of f.
fn with_sid<T>(logon: bool, f: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    let mut token = null_mut();
    let class = if logon { TokenLogonSid } else { TokenUser };
    let mut len = 0;
    // SAFETY: query the current process's token. The second call has the returned
    // capacity and word alignment. Both token structures contain pointers.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        GetTokenInformation(token, class, null_mut(), 0, &mut len);
        let mut buf = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        let result = GetTokenInformation(token, class, buf.as_mut_ptr().cast(), len, &mut len);
        let err = io::Error::last_os_error();
        CloseHandle(token);
        if result == 0 {
            return Err(err);
        }
        if logon {
            let groups = &*buf.as_ptr().cast::<TOKEN_GROUPS>();
            if groups.GroupCount != 1 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            f(groups.Groups[0].Sid)
        } else {
            f((*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid)
        }
    }
}

fn sid_string(logon: bool) -> io::Result<String> {
    with_sid(logon, |sid| {
        let mut text = null_mut();
        // SAFETY: conversion returns a LocalAlloc NUL-terminated wide string.
        unsafe {
            if ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut n = 0;
            while *text.add(n) != 0 {
                n += 1
            }
            let result = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            Ok(result)
        }
    })
}

fn pipe(id: Uuid, first: bool) -> io::Result<NamedPipeServer> {
    let sddl = format!(
        "O:{}D:P(A;;GA;;;{})\0",
        sid_string(false)?,
        sid_string(true)?
    )
    .encode_utf16()
    .collect::<Vec<_>>();
    let mut descriptor = null_mut();
    // SAFETY: the descriptor belongs to this call until CreateNamedPipeW returns.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name(id), (&raw mut attrs).cast());
        LocalFree(descriptor);
        result
    }
}
pub async fn connect(id: Uuid) -> io::Result<NamedPipeClient> {
    // A concurrent caller may have connected before the server replenishes
    // its listening instance. The client deadline bounds these retries.
    let client = loop {
        match ClientOptions::new().open(name(id)) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await
            }
            result => break result?,
        }
    };
    with_sid(false, |sid| {
        let mut owner = null_mut();
        let mut descriptor = null_mut();
        // SAFETY: the client handle remains open. The owner borrows the descriptor.
        unsafe {
            let status = GetSecurityInfo(
                client.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut descriptor,
            );
            if status != 0 {
                return Err(io::Error::from_raw_os_error(status as i32));
            }
            let ok = !owner.is_null() && EqualSid(owner, sid) != 0;
            LocalFree(descriptor);
            if !ok {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        Ok(())
    })?;
    Ok(client)
}

pub struct Listener {
    id: Uuid,
    marker: PathBuf,
    server: NamedPipeServer,
}
impl Listener {
    pub fn bind() -> io::Result<Self> {
        let id = Uuid::new_v4();
        let server = pipe(id, true)?;
        let marker = directory()?.join(id.to_string());
        fs::File::create_new(&marker)?;
        Ok(Self { id, marker, server })
    }
    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        self.server.connect().await?;
        Ok(mem::replace(&mut self.server, pipe(self.id, false)?))
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.marker);
    }
}
