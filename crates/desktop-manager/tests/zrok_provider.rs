use desktop_manager::{model::{Workspace,Secrets}, tunnel, Manager};
use std::{env,io::{self,Write},net::TcpListener,path::Path,thread,time::Duration};
use serde_json::json;

// Child mode uses no network or account. Inspect argv, never launch a real provider.
fn fixture(args: &[String]) {
    let mode=env::var("CTM_TEST_ZROK_MODE").unwrap();
    if args[0]=="list" {
        assert_eq!(args, ["list","names","--json","--namespace-token","public"]);
        if mode=="account" {std::process::exit(2);}
        println!("{}",json!([{"name":"fixture","namespaceToken":"public","reserved":mode!="temporary","shareToken":if mode=="busy" {"held"} else {""}}]));
        return;
    }
    assert_eq!(args[0],"share"); assert_eq!(args[1],"public");
    assert!(args[2].starts_with("http://127.0.0.1:"));
    assert_eq!(&args[3..], ["--headless","--force-local","--name-selection","public:fixture"]);
    std::fs::write(env::var_os("CTM_TEST_ZROK_STARTED").unwrap(), "started").unwrap();
    if mode=="exit" {eprintln!("reserved name already in use");std::process::exit(2);}
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT};
        unsafe extern "system" fn on_break(event:u32)->i32 {
            if event==CTRL_BREAK_EVENT {
                BREAK_RECEIVED.store(true,std::sync::atomic::Ordering::SeqCst);
                return 1;
            }
            0
        }
        assert_ne!(SetConsoleCtrlHandler(Some(on_break),1),0);
    }
    eprintln!("sensitive fixture only: /mcp?token=private-fixture-value");
    eprintln!("access your zrok share at the following endpoints:");
    eprintln!(" https://fixture.example.test");
    io::stderr().flush().unwrap();
    for _ in 0..900 {
        #[cfg(windows)]
        if BREAK_RECEIVED.load(std::sync::atomic::Ordering::SeqCst) {
            std::fs::write(env::var_os("CTM_TEST_ZROK_RELEASED").unwrap(),"released").unwrap();
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn rejected(w: &Workspace, dir: &Path) -> bool {
    tunnel::start(w,&Secrets::default(),dir).is_err()
}

#[cfg(windows)]
static BREAK_RECEIVED: std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);

fn main() {
    if let Some(code)=desktop_manager::supervisor::run_if_requested(){std::process::exit(code);}
    let args:Vec<_>=env::args().skip(1).collect();
    if args.first().is_some_and(|a| a=="list" || a=="share") { fixture(&args); return; }
    let dir=tempfile::tempdir().unwrap();
    let flag=dir.path().join("started");
    env::set_var("CTM_TEST_ZROK_STARTED",&flag);
    env::set_var("CTM_TEST_ZROK_RELEASED",dir.path().join("released"));
    let port=TcpListener::bind(("127.0.0.1",0)).unwrap().local_addr().unwrap().port();
    let mut w:Workspace=serde_json::from_value(json!({"name":"Fixture","path":dir.path(),"port":port,
        "access":"zrok","auth":"bearer","publicUrl":"https://fixture.example.test","zrokExecutable":env::current_exe().unwrap(),
        "zrokNamespace":"public","zrokName":"fixture"})).unwrap();
    let legacy:Workspace=serde_json::from_value(json!({"name":"Legacy","path":dir.path()})).unwrap();
    assert!(legacy.zrok_executable.is_empty());
    let home=dir.path().join("config");
    let manager=Manager::open(home.clone()).unwrap();
    let saved=manager.save_workspace(w.clone(),None).unwrap();
    drop(manager);
    let reopened=Manager::open(home).unwrap();
    let persisted=reopened.snapshot().workspaces.into_iter().find(|v| v.id==saved.id).unwrap();
    assert_eq!(persisted.zrok_name,"fixture");
    assert_eq!(persisted.port,port);
    assert!(reopened.check_public_route(&saved.id).is_err());
    w.auth="noauth".into();
    assert!(reopened.save_workspace(w.clone(),None).is_err());
    assert!(rejected(&w,dir.path()));
    w.auth="bearer".into();
    let exe=w.zrok_executable.clone();
    w.zrok_executable=dir.path().join("missing-zrok2").display().to_string();
    assert!(rejected(&w,dir.path()));
    w.zrok_executable=exe;
    for mode in ["account","busy","temporary"] {
        env::set_var("CTM_TEST_ZROK_MODE",mode);
        assert!(rejected(&w,dir.path())); assert!(!flag.exists());
    }
    env::set_var("CTM_TEST_ZROK_MODE","exit");
    assert!(rejected(&w,dir.path())); assert!(flag.exists());
    env::set_var("CTM_TEST_ZROK_MODE","success");
    let (mut child,url)=tunnel::start(&w,&Secrets::default(),dir.path()).unwrap();
    assert_eq!(url,w.public_url); assert!(child.alive());
    child.stop().unwrap(); assert!(!child.alive());
    #[cfg(windows)]
    assert!(dir.path().join("released").is_file(),"provider received its own CTRL_BREAK_EVENT and performed cleanup");
    let log=std::fs::read_to_string(dir.path().join("tunnel.log")).unwrap();
    assert!(log.contains("reserved endpoint ready"));
    assert!(!log.contains("private-fixture-value"));
    println!("zrok provider: native fixture lifecycle, auth, reservation, old config and fixed port passed");
}
