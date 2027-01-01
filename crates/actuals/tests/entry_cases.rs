//! 起動の入口（1 つの exe のモード分け。Python 版 main.py・bridge.py を移したもの）
mod common;

use std::sync::{Mutex, MutexGuard};

use actuals::app::settings::Paths;
use actuals::entry::{self, Cmd};
use actuals::web::process;
use actuals::web::serve::{self, ServeOpts};
use actuals::web::Req;
use common::Tmp;
use serde_json::json;

static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

fn a(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn modes_from_args() {
    assert_eq!(entry::parse_args(&a(&[])), Ok(Cmd::Desktop));
    assert_eq!(entry::parse_args(&a(&["--browser"])), Ok(Cmd::Browser { open_browser: true, port: None }));
    // Python 版 start_app.py の引数のまま
    assert_eq!(entry::parse_args(&a(&["--no-browser", "--port", "0"])), Ok(Cmd::Browser { open_browser: false, port: Some(0) }));
    assert_eq!(entry::parse_args(&a(&["--browser", "--port=8760"])), Ok(Cmd::Browser { open_browser: true, port: Some(8760) }));
    assert_eq!(entry::parse_args(&a(&["--stop"])), Ok(Cmd::Stop));
    assert_eq!(entry::parse_args(&a(&["--import-workbook", "C:\\旧\\倉入.xlsm", "--with-conditions"])),
               Ok(Cmd::ImportWorkbook { path: "C:\\旧\\倉入.xlsm".into(), with_conditions: true }));
    assert_eq!(entry::parse_args(&a(&["--help"])), Ok(Cmd::Help));
    assert!(entry::parse_args(&a(&["--port", "x"])).unwrap_err().contains("--port"));
    assert!(entry::parse_args(&a(&["--import-workbook"])).unwrap_err().contains("値がありません"));
    assert!(entry::parse_args(&a(&["--what"])).unwrap_err().contains("--what"));
}

#[test]
fn desktop_and_browser_do_not_run_together() {
    let _g = one();
    let tmp = Tmp::new("entry");
    let home = tmp.0.join("home");
    std::env::set_var("ACTUALS_DASHBOARD_HOME", &home);
    std::env::set_var("ACTUALS_NO_DIALOG", "1");
    std::env::set_var("ACTUALS_TOOL_CONFIG", "{DATA}/config");
    let paths = Paths::new(&home);

    // デスクトップ版を始める: 錠と server.json（url は空・mode desktop・exe_pid は自分）
    let mut d = entry::desktop_start().expect("起動できる");
    let lock = process::read_json(&paths.runtime().join("web.lock"));
    assert_eq!(lock["mode"], json!("desktop"));
    assert_eq!(lock["exe_pid"], json!(std::process::id()));
    let info = process::read_json(&paths.runtime().join("server.json"));
    assert_eq!((info["url"].clone(), info["mode"].clone()), (json!(""), json!("desktop")));
    assert_eq!(info["instance"], json!(d.app.instance));

    // 画面の要求は同じプロセスの中で答える（窓の中の宛先だけ）
    let r = d.handle(Req { method: "GET".into(), path: "/api/health".into(), query: String::new(),
                           headers: vec![("Host".into(), "app.localhost".into())], body: vec![] });
    assert_eq!(r.status, 200);
    let r = d.handle(Req { method: "GET".into(), path: "/api/health".into(), query: String::new(),
                           headers: vec![("Host".into(), "127.0.0.1:8751".into())], body: vec![] });
    assert_eq!(r.status, 403);

    // デスクトップ版がもう 1 つ → 断る
    let e = entry::desktop_start().err().expect("2 つ目は断る");
    assert_eq!(e.message, "倉入実績集計のデスクトップ版がもう動いています。");
    assert_eq!(e.rc, 5);
    // ブラウザ版 → 5 で止まる
    assert_eq!(serve::serve(&paths, ServeOpts { open_browser: false, port: Some(0), ready: None }), 5);

    // 終える: 錠と server.json を片付ける（何度呼んでもよい）
    d.finish();
    d.finish();
    assert!(!paths.runtime().join("web.lock").exists());
    assert!(!paths.runtime().join("server.json").exists());

    // ブラウザ版が動いている → デスクトップ版は理由を出して起動しない
    let mut b = process::LocalLock::new(paths.runtime().join("web.lock"), "browser");
    b.acquire().unwrap();
    let e = entry::desktop_start().err().expect("ブラウザ版が動いている");
    assert_eq!(e.message, "倉入実績集計のブラウザ版が動いています。デスクトップ版とブラウザ版は同時に使えません。");
    assert_eq!(e.hint, "ブラウザ版の画面を使うか、閉じてから（止まらない時は stop.bat）デスクトップ版を開いてください。");
    b.release();
    drop(d);

    // ブラウザ版が終われば、デスクトップ版は起動できる（Python 版 test_bridge の test_desktop_after_browser_stops）
    let mut d2 = entry::desktop_start().expect("ブラウザ版が終わった後は起動できる");
    d2.finish();
    // デスクトップ版が終われば、ブラウザ版は起動できる（test_browser_after_desktop_stops）
    let (tx, rx) = std::sync::mpsc::channel();
    let p2 = paths.clone();
    let t = std::thread::spawn(move || serve::serve(&p2, ServeOpts { open_browser: false, port: Some(0), ready: Some(tx) }));
    let started = rx.recv_timeout(std::time::Duration::from_secs(20)).expect("ブラウザ版が始まる");
    assert!(started.url.starts_with("http://127.0.0.1:"));
    assert_eq!(process::read_json(&paths.runtime().join("web.lock"))["mode"], json!("browser"));
    started.app.request_shutdown("user");
    assert_eq!(t.join().unwrap(), 0);
    assert!(!paths.runtime().join("web.lock").exists());

    // 移行（--import-workbook）: 無いファイルは 1
    let rc = entry::run(&Cmd::ImportWorkbook { path: tmp.0.join("無い.xlsm").to_string_lossy().to_string(), with_conditions: false }, &[], false);
    assert_eq!(rc, 1);
    // stop: 動いていなければ 0
    assert_eq!(entry::run(&Cmd::Stop, &[], false), 0);
    std::env::remove_var("ACTUALS_DASHBOARD_HOME");
}

/// 版の番号は Cargo.toml（ワークスペース）の 1 か所だけ。ほかの設定には書かない
#[test]
fn version_in_one_place() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
    for p in ["config/app.json", "src-tauri/tauri.conf.json"] {
        let v: serde_json::Value = serde_json::from_str(&read(p)).unwrap();
        assert!(v.get("version").is_none(), "{p} に版の番号がある");
    }
    for p in ["src-tauri/Cargo.toml", "crates/actuals/Cargo.toml"] {
        assert!(read(p).lines().any(|l| l == "version.workspace = true"), "{p}");
    }
    let v = read("Cargo.toml").lines().find(|l| l.starts_with("version = ")).unwrap().split('"').nth(1).unwrap().to_string();
    assert_eq!((actuals::app::settings::version(), actuals::app::settings::app_info()["version"].as_str().unwrap()), (v.clone(), v.as_str()));
}
