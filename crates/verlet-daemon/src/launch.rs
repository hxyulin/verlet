use std::{io, process::Stdio};

/// Start the service from this binary, so both sides have the same features.
/// It gets its own process group and outlives this command and its terminal job.
///
/// # Errors
/// Returns errors locating or launching this executable.
pub fn launch_current(arg: &str) -> io::Result<()> {
    let mut service = std::process::Command::new(std::env::current_exe()?);
    service
        .arg(arg)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        service.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        exclude_stdio_pipes()?;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP
        service.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    let mut child = service.spawn()?;
    // A desktop may outlive multiple idle daemon processes. Reap each
    // child without tying the service lifetime to the launcher.
    std::thread::Builder::new()
        .name("verlet-daemon-wait".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map(drop)
}

/// Redirecting the daemon to NUL still lets Windows copy inheritable handles.
/// A script capturing `attach` would wait for EOF until the daemon stopped.
#[cfg(windows)]
fn exclude_stdio_pipes() -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::{
        Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
        Storage::FileSystem::{FILE_TYPE_PIPE, GetFileType},
    };

    for handle in [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ] {
        // SAFETY: These are borrowed process handles. Only clear inheritance
        // on pipes. The CLI keeps using them and never closes them here.
        unsafe {
            if GetFileType(handle) == FILE_TYPE_PIPE
                && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}
