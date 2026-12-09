//! Private Unix parent-liveness mode, entered before native GUI initialization.
//!
//! This is process-group supervision, not a security sandbox. Ordinary children
//! stay in the owned group. Deliberately detached children can only be stopped
//! if their birth identity was observed; SIGKILL of the supervisor itself has
//! no cleanup handler. Windows instead uses its existing kill-on-close Job.

/// Private native argv prefix. Never contains credentials or serialized config.
pub const ARGUMENT: &str = "--desktop-supervise";

/// Call before Tauri (or any background threads). A return value means private
/// supervisor mode was requested and the caller must immediately exit with it.
pub fn run_if_requested() -> Option<i32> {
    #[cfg(windows)]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new(ZROK_ARGUMENT)) {
            return Some(run_zrok_windows(args).unwrap_or_else(|_| {
                eprintln!("zrok supervision failed");
                73
            }));
        }
    }
    #[cfg(unix)]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() != Some(std::ffi::OsStr::new(ARGUMENT)) {
            return None;
        }
        if args.next().as_deref() != Some(std::ffi::OsStr::new("--")) {
            eprintln!("Invalid private supervisor invocation");
            return Some(2);
        }
        let Some(program) = args.next() else {
            eprintln!("Missing private supervisor executable");
            return Some(2);
        };
        let mut command = std::process::Command::new(program);
        command.args(args);
        Some(match run(command) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("Desktop supervisor failed: {error:#}");
                1
            }
        })
    }
    #[cfg(not(unix))]
    None
}

#[cfg(unix)]
pub(crate) fn close_on_exec(fd: std::os::fd::RawFd) -> anyhow::Result<()> {
    use anyhow::Context;
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } == -1 {
        return Err(std::io::Error::last_os_error()).context("Could not protect liveness pipe");
    }
    Ok(())
}

#[cfg(unix)]
fn parent_alive(timeout_ms: i32) -> std::io::Result<bool> {
    let mut fd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let result = unsafe { libc::poll(&mut fd, 1, timeout_ms) };
    if result < 0 {
        let error = std::io::Error::last_os_error();
        return if error.kind() == std::io::ErrorKind::Interrupted {
            Ok(true)
        } else {
            Err(error)
        };
    }
    if fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
        return Ok(false);
    }
    if fd.revents & libc::POLLIN != 0 {
        let mut byte = 0u8;
        let count = unsafe { libc::read(libc::STDIN_FILENO, (&mut byte as *mut u8).cast(), 1) };
        if count < 0 {
            return Err(std::io::Error::last_os_error());
        }
        return Ok(count != 0);
    }
    Ok(true)
}

#[cfg(unix)]
fn run(mut command: std::process::Command) -> anyhow::Result<i32> {
    use crate::process::ManagedProcess;
    use anyhow::{bail, Context};
    use std::{
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
        time::{Duration, Instant},
    };

    // Reject interactive/manual invocation. The liveness read end is private,
    // CLOEXEC, and the actual command receives /dev/null instead of this stdin.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(libc::STDIN_FILENO, &mut stat) } == -1
        || stat.st_mode & libc::S_IFMT != libc::S_IFIFO
    {
        bail!("Supervisor requires a private parent-liveness pipe");
    }
    close_on_exec(libc::STDIN_FILENO)?;
    let stopping = Arc::new(AtomicBool::new(false));
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(&stopping))
            .context("Could not register supervisor shutdown handler")?;
    }
    if !parent_alive(0)? || stopping.load(Ordering::Relaxed) {
        return Ok(0);
    }
    let mut process = ManagedProcess::spawn_inherited(&mut command)?;
    let mut next_observation = Instant::now();
    while process.alive() && !stopping.load(Ordering::Relaxed) && parent_alive(50)? {
        if Instant::now() >= next_observation {
            process.metrics();
            // Observation only seeds cleanup identities; stop() rescans first.
            next_observation = Instant::now() + Duration::from_secs(1);
        }
    }
    let exit_code = process.exit_code().unwrap_or(0);
    process
        .stop()
        .context("Could not stop supervised process group")?;
    Ok(exit_code)
}

#[cfg(windows)]
pub(crate) const ZROK_ARGUMENT: &str = "--desktop-zrok-supervise";

// The GUI never attaches to another application's console. This helper owns
// a private child process group, with the parent's Job covering both processes.
// A clean stop gives the provider a chance to release its own remote mapping.
#[cfg(windows)]
fn run_zrok_windows(mut args: impl Iterator<Item = std::ffi::OsString>) -> anyhow::Result<i32> {
    use anyhow::{bail, Context};
    use std::{
        io::Read,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::Console::{
        AllocConsole, GenerateConsoleCtrlEvent, GetConsoleProcessList, GetConsoleWindow,
        CTRL_BREAK_EVENT,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    let exe = args.next().context("missing provider executable")?;
    if !std::path::Path::new(&exe).is_absolute() {
        bail!("provider path is not absolute");
    }
    let args: Vec<_> = args.collect();
    if args.len() != 7
        || args[0] != "share"
        || args[1] != "public"
        || args[3] != "--headless"
        || args[4] != "--force-local"
        || args[5] != "--name-selection"
    {
        bail!("invalid provider invocation");
    }
    // Never borrow or manipulate the user's terminal. In a console-less GUI
    // process allocate our own; a hidden-console launch already has one.
    use std::os::windows::io::AsHandle;
    // AllocConsole may initialize standard handles; duplicate the supervision
    // pipes first so GUI and console-subsystem hosts follow the same contract.
    let mut control = std::fs::File::from(std::io::stdin().as_handle().try_clone_to_owned()?);
    let out = std::io::stdout().as_handle().try_clone_to_owned()?;
    let err = std::io::stderr().as_handle().try_clone_to_owned()?;
    let mut ids = [0u32; 1];
    unsafe {
        let count = GetConsoleProcessList(ids.as_mut_ptr(), 1);
        if count == 0 {
            if AllocConsole() == 0 {
                bail!("could not allocate a private provider console");
            }
            let hwnd = GetConsoleWindow();
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_HIDE);
            }
        } else if count != 1 || ids[0] != std::process::id() {
            bail!("provider console is not private");
        }
    }
    let mut child = Command::new(exe)
        .args(args)
        .creation_flags(0x00000200) // CREATE_NEW_PROCESS_GROUP
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()?;
    let (done, stop) = mpsc::channel();
    thread::spawn(move || {
        let mut byte = [0u8; 1];
        let _ = control.read(&mut byte);
        let _ = done.send(());
    });
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status.code().unwrap_or(1));
        }
        if stop.recv_timeout(Duration::from_millis(50)).is_ok() {
            break;
        }
    }
    // child holds a process handle and owns a distinct, nonzero process group.
    // Do not send to PID zero (broadcast) or to any other existing share.
    let pid = child.id();
    if pid == 0 || unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) } == 0 {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(73);
    }
    let until = Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(if status.success() { 0 } else { 73 });
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(73);
        }
        thread::sleep(Duration::from_millis(40));
    }
}
