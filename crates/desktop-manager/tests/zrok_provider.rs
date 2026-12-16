use desktop_manager::{
    model::{Secrets, Workspace},
    tunnel, Manager,
};
use serde_json::json;
use std::{
    env,
    io::{self, Write},
    net::TcpListener,
    path::Path,
    thread,
    time::Duration,
};

// Child mode uses no network or account. Inspect argv, never launch a real provider.
fn fixture(args: &[String]) {
    let mode = env::var("CTM_TEST_ZROK_MODE").unwrap();
    let remote = std::path::PathBuf::from(env::var_os("CTM_TEST_ZROK_REMOTE").unwrap());
    if args[0] == "delete" {
        assert_eq!(args, ["delete", "share", "owned-session"]);
        assert_eq!(std::fs::read_to_string(&remote).unwrap(), "owned-session");
        std::fs::remove_file(remote).unwrap();
        return;
    }
    if args[0] == "list" {
        assert_eq!(
            args,
            ["list", "names", "--json", "--namespace-token", "public"]
        );
        if mode == "account" {
            std::process::exit(2);
        }
        let token = if mode == "busy" {
            "held".to_string()
        } else {
            std::fs::read_to_string(remote).unwrap_or_default()
        };
        let response = json!([{
            "name": "fixture",
            "namespaceToken": "public",
            "reserved": mode != "temporary",
            "shareToken": token
        }]);
        println!("{response}");
        return;
    }
    assert_eq!(args[0], "share");
    assert_eq!(args[1], "public");
    assert!(args[2].starts_with("http://127.0.0.1:"));
    assert_eq!(
        &args[3..],
        [
            "--headless",
            "--force-local",
            "--name-selection",
            "public:fixture"
        ]
    );
    std::fs::write(env::var_os("CTM_TEST_ZROK_STARTED").unwrap(), "started").unwrap();
    if mode == "exit" {
        eprintln!("reserved name already in use");
        std::process::exit(2);
    }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT};
        unsafe extern "system" fn on_break(event: u32) -> i32 {
            if event == CTRL_BREAK_EVENT {
                BREAK_RECEIVED.store(true, std::sync::atomic::Ordering::SeqCst);
                return 1;
            }
            0
        }
        assert_ne!(SetConsoleCtrlHandler(Some(on_break), 1), 0);
    }
    std::fs::write(&remote, "owned-session").unwrap();
    eprintln!("sensitive fixture only: /mcp?token=private-fixture-value");
    eprintln!("access your zrok share at the following endpoints:");
    eprintln!(" https://fixture.example.test");
    io::stderr().flush().unwrap();
    for _ in 0..900 {
        if mode == "late-exit" && Path::new(&env::var_os("CTM_TEST_ZROK_CRASH").unwrap()).exists() {
            std::process::exit(1);
        }
        #[cfg(windows)]
        if BREAK_RECEIVED.load(std::sync::atomic::Ordering::SeqCst) {
            std::fs::write(env::var_os("CTM_TEST_ZROK_RELEASED").unwrap(), "released").unwrap();
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn rejected(w: &Workspace, dir: &Path) -> bool {
    tunnel::start(w, &Secrets::default(), dir).is_err()
}

#[cfg(windows)]
static BREAK_RECEIVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn main() {
    if let Some(code) = desktop_manager::supervisor::run_if_requested() {
        std::process::exit(code);
    }
    let args: Vec<_> = env::args().skip(1).collect();
    if args
        .first()
        .is_some_and(|a| matches!(a.as_str(), "list" | "share" | "delete"))
    {
        fixture(&args);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let flag = dir.path().join("started");
    let remote = dir.path().join("remote");
    env::set_var("CTM_TEST_ZROK_REMOTE", &remote);
    env::set_var("CTM_TEST_ZROK_STARTED", &flag);
    env::set_var("CTM_TEST_ZROK_RELEASED", dir.path().join("released"));
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut w:Workspace=serde_json::from_value(json!({"name":"Fixture","path":dir.path(),"port":port,
        "access":"zrok","auth":"bearer","publicUrl":"https://fixture.example.test","zrokExecutable":env::current_exe().unwrap(),
        "zrokNamespace":"public","zrokName":"fixture"})).unwrap();
    let legacy: Workspace =
        serde_json::from_value(json!({"name":"Legacy","path":dir.path()})).unwrap();
    assert!(legacy.zrok_executable.is_empty());
    let home = dir.path().join("config");
    let manager = Manager::open(home.clone()).unwrap();
    let saved = manager.save_workspace(w.clone(), None).unwrap();
    drop(manager);
    let reopened = Manager::open(home).unwrap();
    let persisted = reopened
        .snapshot()
        .workspaces
        .into_iter()
        .find(|v| v.id == saved.id)
        .unwrap();
    assert_eq!(persisted.zrok_name, "fixture");
    assert_eq!(persisted.port, port);
    assert!(reopened.check_public_route(&saved.id).is_err());
    w.auth = "noauth".into();
    assert!(reopened.save_workspace(w.clone(), None).is_err());
    assert!(rejected(&w, dir.path()));
    w.auth = "bearer".into();
    let exe = w.zrok_executable.clone();
    w.zrok_executable = dir.path().join("missing-zrok2").display().to_string();
    assert!(rejected(&w, dir.path()));
    w.zrok_executable = exe;
    for mode in ["account", "busy", "temporary"] {
        env::set_var("CTM_TEST_ZROK_MODE", mode);
        assert!(rejected(&w, dir.path()));
        assert!(!flag.exists());
    }
    env::set_var("CTM_TEST_ZROK_MODE", "exit");
    assert!(rejected(&w, dir.path()));
    assert!(flag.exists());
    env::set_var("CTM_TEST_ZROK_MODE", "success");
    let (mut child, url) = tunnel::start(&w, &Secrets::default(), dir.path()).unwrap();
    assert_eq!(url, w.public_url);
    assert!(child.alive());
    child.stop().unwrap();
    assert!(!child.alive());
    #[cfg(windows)]
    assert!(
        dir.path().join("released").is_file(),
        "provider received its own CTRL_BREAK_EVENT and performed cleanup"
    );
    let log = std::fs::read_to_string(dir.path().join("tunnel.log")).unwrap();
    assert!(log.contains("reserved endpoint ready"));
    assert!(!log.contains("private-fixture-value"));
    // The local process is gone but the controller still holds the old share.
    std::fs::write(&remote, "someone-else").unwrap();
    assert!(rejected(&w, dir.path()));
    assert_eq!(std::fs::read_to_string(&remote).unwrap(), "someone-else");
    std::fs::write(&remote, "owned-session").unwrap();
    let mut other = w.clone();
    other.port = if w.port == 65535 { 65534 } else { w.port + 1 };
    assert!(rejected(&other, dir.path()));
    assert_eq!(std::fs::read_to_string(&remote).unwrap(), "owned-session");
    let (mut recovered, _) = tunnel::start(&w, &Secrets::default(), dir.path()).unwrap();
    recovered.stop().unwrap();
    std::fs::remove_file(&remote).unwrap();
    // Exit a ready provider on demand. Manager's public endpoint must clear,
    // while the real local HTTP process remains healthy and on the same port.
    let crash = dir.path().join("requested-fixture-exit");
    env::set_var("CTM_TEST_ZROK_MODE", "late-exit");
    env::set_var("CTM_TEST_ZROK_CRASH", &crash);
    w.id = saved.id.clone();
    w.core_command = vec![
        env::var("PYTHON")
            .unwrap_or_else(|_| if cfg!(windows) { "python" } else { "python3" }.to_owned()),
        format!("{}/tests/fixtures/fake_core.py", env!("CARGO_MANIFEST_DIR")),
    ];
    let w = reopened.save_workspace(w, None).unwrap();
    let status = reopened.start(&w.id).unwrap();
    let running_pid = status.pid;
    assert_eq!(status.public_state, "connected");
    assert_eq!(status.local_state, "ready");
    assert_eq!(status.public_endpoint, "https://fixture.example.test/mcp");
    std::fs::write(&crash, "exit owned fixture").unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        reopened.refresh();
        let status = reopened.snapshot().statuses.remove(0);
        if status.public_state == "error" {
            assert_eq!(status.local_state, "ready");
            assert_eq!(status.state, "running");
            assert!(status.public_endpoint.is_empty());
            assert!(reopened.check_public_route(&w.id).is_err());
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "late provider exit was not observed"
        );
        thread::sleep(Duration::from_millis(50));
    }
    std::fs::remove_file(&crash).unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(45);
    loop {
        reopened.refresh();
        let status = reopened.snapshot().statuses.remove(0);
        if status.public_state == "connected" {
            assert_eq!(status.public_endpoint, "https://fixture.example.test/mcp");
            assert_eq!(status.pid, running_pid);
            break;
        }
        assert!(std::time::Instant::now() < until, "zrok did not reconnect");
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(reopened.stop(&w.id).unwrap().state, "stopped");
    println!("zrok provider: native fixture lifecycle, auth, reservation, old config and fixed port passed");
}
