//! stop.bat（動いている画面の終了）と、番号の使い回し（Python 版 tests/test_paths.py の Stop を移したもの）。
//! 画面は別のプロセス（試験用の入口 actuals-cli --browser）で動かす。
mod common;

use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use actuals::app::settings::Paths;
use actuals::web::process::{self, LocalLock};
use actuals::web::serve;
use common::Tmp;
use serde_json::json;

static ONE: Mutex<()> = Mutex::new(());

struct Env {
    _g: MutexGuard<'static, ()>,
    _t: Tmp,
    paths: Paths,
}

fn env() -> Env {
    let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let t = Tmp::new("stop");
    let paths = Paths::new(t.0.join("home"));
    std::fs::create_dir_all(paths.runtime()).unwrap();
    std::env::set_var("ACTUALS_NO_DIALOG", "1");
    Env { _g: g, _t: t, paths }
}

fn w(paths: &Paths, name: &str, v: serde_json::Value) {
    std::fs::write(paths.runtime().join(name), v.to_string()).unwrap();
}

/// ツールとは関係のない、いま動いているプログラム
fn other() -> Child {
    let mut c = if cfg!(windows) {
        let mut c = Command::new("ping");
        c.args(["-n", "61", "127.0.0.1"]);
        c
    } else {
        let mut c = Command::new("sleep");
        c.arg("60");
        c
    };
    c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn browser(paths: &Paths) -> Child {
    Command::new(env!("CARGO_BIN_EXE_actuals-cli"))
        .args(["--no-browser", "--port", "0"])
        .env("ACTUALS_DASHBOARD_HOME", &paths.base)
        .env("ACTUALS_NO_DIALOG", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn wait_exit(c: &mut Child, sec: u64) -> Option<std::process::ExitStatus> {
    for _ in 0..sec * 10 {
        if let Some(s) = c.try_wait().unwrap() {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

fn running(c: &mut Child) -> bool {
    c.try_wait().unwrap().is_none()
}

#[test]
fn test_not_running() {
    let e = env();
    assert_eq!(serve::stop_running(&e.paths, 15.0), 0);
}

#[test]
fn test_stale_files_are_cleaned() {
    let e = env();
    w(&e.paths, "web.lock", json!({"pid": 999999}));
    w(&e.paths, "server.json", json!({"url": "http://127.0.0.1:1/", "pid": 999999}));
    assert_eq!(serve::stop_running(&e.paths, 15.0), 0);
    assert!(!e.paths.runtime().join("web.lock").exists());
}

#[test]
fn test_graceful_stop() {
    let e = env();
    let mut p = browser(&e.paths);
    for _ in 0..100 {
        if e.paths.runtime().join("server.json").exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(serve::stop_running(&e.paths, 15.0), 0);
    let st = wait_exit(&mut p, 10);
    if st.is_none() {
        let _ = p.kill();
    }
    assert!(st.is_some(), "画面が終わらない");
    assert!(st.unwrap().success());
    assert!(!e.paths.runtime().join("web.lock").exists());
}

#[test]
fn test_is_ours_needs_pid_and_start_time() {
    let _e = env();
    let me = process::lock_record("browser");
    assert!(process::is_ours(&me));
    let mut o = other();
    std::thread::sleep(Duration::from_millis(200));
    let st = process::proc_started(o.id()).expect("起動時刻");
    let rec = |v: serde_json::Value| v.as_object().unwrap().clone();
    assert!(process::is_ours(&rec(json!({"pid": o.id(), "started": st}))));
    assert!(!process::is_ours(&rec(json!({"pid": o.id(), "started": st - 3600.0})))); // 番号は同じでも別物
    assert!(!process::is_ours(&rec(json!({"pid": o.id(), "time": "2020-01-01T00:00:00"})))); // 書いた後に起動 → 本人ではない
    assert!(process::is_ours(&rec(json!({"pid": o.id(), "time": "2999-01-01T00:00:00"}))));
    let _ = o.kill();
    let _ = o.wait();
    assert!(!process::is_ours(&rec(json!({"pid": 999999, "started": 0}))));
}

#[test]
fn test_reused_pid_lock_is_tidied_and_lock_taken() {
    let e = env();
    let mut o = other();
    w(&e.paths, "web.lock", json!({"pid": o.id(), "time": "2020-01-01T00:00:00"}));
    let mut lock = LocalLock::new(e.paths.runtime().join("web.lock"), "browser");
    lock.acquire().unwrap();
    assert_eq!(process::read_json(&e.paths.runtime().join("web.lock"))["pid"], json!(std::process::id()));
    lock.release();
    assert!(running(&mut o)); // 関係のないプログラムは終わらせない
    let _ = o.kill();
    let _ = o.wait();
}

#[test]
fn test_stop_does_not_kill_reused_pid() {
    let e = env();
    let mut o = other();
    std::thread::sleep(Duration::from_millis(200));
    let st = process::proc_started(o.id()).unwrap() - 3600.0;
    w(&e.paths, "web.lock", json!({"pid": o.id(), "started": st}));
    w(&e.paths, "server.json", json!({"url": "http://127.0.0.1:1/", "pid": o.id(), "started": st}));
    assert_eq!(serve::stop_running(&e.paths, 1.0), 0);
    std::thread::sleep(Duration::from_millis(300));
    assert!(running(&mut o)); // 終わらせていない
    assert!(!e.paths.runtime().join("web.lock").exists()); // 片付けた
    assert!(!e.paths.runtime().join("server.json").exists());
    let _ = o.kill();
    let _ = o.wait();
}

#[test]
fn test_start_after_reboot_with_reused_pid() {
    let e = env();
    let mut o = other();
    w(&e.paths, "web.lock", json!({"pid": o.id(), "time": "2020-01-01T00:00:00"}));
    w(&e.paths, "server.json", json!({"url": "http://127.0.0.1:1/", "pid": o.id()}));
    let mut p = browser(&e.paths);
    let info_of = || process::read_json(&e.paths.runtime().join("server.json"));
    for _ in 0..100 {
        if info_of().get("pid") == Some(&json!(p.id())) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let info = info_of();
    assert_eq!(info["pid"], json!(p.id()));
    assert!(info.get("started").is_some());
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(serve::stop_running(&e.paths, 15.0), 0);
    if wait_exit(&mut p, 10).is_none() {
        let _ = p.kill();
        panic!("画面が終わらない");
    }
    assert!(running(&mut o));
    let _ = o.kill();
    let _ = o.wait();
}

#[test]
fn test_hung_process_is_not_killed_without_force() {
    // 連携契約 v1 §6: 答えない（保存していない変更があるか分からない）ときは落とさずに 3。落とすのは --force の時だけ
    let e = env();
    let mut o = other();
    std::thread::sleep(Duration::from_millis(200));
    w(&e.paths, "web.lock", json!({"pid": o.id()}));
    w(&e.paths, "server.json", json!({"url": "http://127.0.0.1:1/", "pid": o.id()}));
    assert_eq!(serve::stop_running(&e.paths, 1.0), 3);
    assert!(running(&mut o));
    assert!(e.paths.runtime().join("web.lock").exists());
    let (line, rc) = actuals::control::stop(&e.paths, true, &Default::default());
    assert_eq!(rc, 0, "{line}");
    assert!(wait_exit(&mut o, 5).is_some());
    assert!(!e.paths.runtime().join("web.lock").exists());
}
