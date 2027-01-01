//! 連携契約 v1（ランチャー ⇔ 業務ツール）。ブラウザ版は別のプロセス（試験用の入口 actuals-cli）で動かして、
//! 標準出力の通知・--status・--stop・2 つ目の起動・処理中の扱いを確かめる。画面の合図（未保存・表か裏か）と
//! 表示の好み（ui.json）は同じプロセスの中で確かめる。
mod common;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use actuals::app::settings::Paths;
use actuals::entry::{self, Cmd};
use actuals::web::{handle, Req, WebApp, CLOSED_GRACE_SEC, PAGE_LAPSE_SEC};
use common::Tmp;
use serde_json::{json, Value as J};

static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("ACTUALS_NO_DIALOG", "1");
    g
}

fn cli(home: &Paths, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_actuals-cli"));
    c.args(args).env("ACTUALS_DASHBOARD_HOME", &home.base).env("ACTUALS_NO_DIALOG", "1").env_remove("LAUNCHER_CONTRACT_TEST_BUSY");
    c
}

/// 1 回きりの呼び出し（--status・--stop）。(標準出力, 終了コード)
fn once(home: &Paths, args: &[&str]) -> (String, i32) {
    let t0 = Instant::now();
    let out = cli(home, args).stdin(Stdio::null()).stderr(Stdio::null()).output().unwrap();
    assert!(t0.elapsed() < Duration::from_secs(40), "{args:?} が長すぎる");
    (String::from_utf8(out.stdout).unwrap(), out.status.code().unwrap_or(-1))
}

struct Tool {
    child: Child,
    lines: std::sync::mpsc::Receiver<String>,
}

fn start(home: &Paths, args: &[&str], busy: bool) -> Tool {
    let mut c = cli(home, args);
    if busy {
        c.env("LAUNCHER_CONTRACT_TEST_BUSY", "1");
    }
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let out = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for l in BufReader::new(out).lines() {
            match l {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        return; // 読む側が先に終わった（標準出力を閉じた）
                    }
                }
                Err(_) => return,
            }
        }
    });
    Tool { child, lines: rx }
}

impl Tool {
    fn event(&self, sec: u64) -> J {
        let l = self.lines.recv_timeout(Duration::from_secs(sec)).expect("通知が来ない");
        serde_json::from_str(&l).unwrap_or_else(|_| panic!("JSON ではない: {l}"))
    }
    fn wait_gone(&mut self, sec: u64) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(sec) {
            if self.child.try_wait().unwrap().is_some() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }
}

impl Drop for Tool {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn health(url: &str) -> J {
    let (st, body) = actuals::web::serve::http_call(url.trim_end_matches('/'), "GET", "/api/health", &[], b"", Duration::from_secs(3)).unwrap();
    assert_eq!(st, 200);
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn args_for_the_contract() {
    let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(entry::parse_args(&a(&["--status"])), Ok(Cmd::Status { text: false }));
    assert_eq!(entry::parse_args(&a(&["--status", "--text"])), Ok(Cmd::Status { text: true }));
    assert_eq!(entry::parse_args(&a(&["--stop", "--force"])), Ok(Cmd::ForceStop));
    assert_eq!(entry::parse_args(&a(&["--stop"])), Ok(Cmd::Stop));
    assert!(entry::parse_args(&a(&["--force"])).is_err());
    assert!(entry::parse_args(&a(&["--text"])).is_err());
    assert_eq!(actuals::control::split_launcher_args(&a(&["--browser", "--launcher-protocol", "1"])), Ok((a(&["--browser"]), true)));
    assert_eq!(actuals::control::split_launcher_args(&a(&["--launcher-protocol=1"])), Ok((vec![], true)));
    assert!(actuals::control::split_launcher_args(&a(&["--launcher-protocol", "2"])).is_err());
    assert!(actuals::control::split_launcher_args(&a(&["--launcher-protocol"])).is_err());
    assert_eq!(entry::parse_command(&a(&["--browser", "--launcher-protocol", "1"])), Ok(Cmd::Browser { open_browser: true, port: None }));
    assert!(entry::parse_command(&a(&["--stop", "--launcher-protocol", "1"])).is_err());
    actuals::control::set_launcher(false);
}

/// ブラウザ版: ready の形・URL と health・--status・2 つ目の起動・--stop・停止後に何も残らない
#[test]
fn browser_ready_status_reuse_stop() {
    let _g = one();
    let t = Tmp::new("contract-b");
    let home = Paths::new(t.0.join("home"));
    assert_eq!(once(&home, &["--status"]).1, 1);
    assert_eq!(once(&home, &["--status", "--text"]), ("動いていません\n".to_string(), 1));
    assert_eq!(once(&home, &["--stop"]), ("倉入実績集計は動いていません。\n".to_string(), 0));

    let mut tool = start(&home, &["--browser", "--launcher-protocol", "1"], false);
    let e = tool.event(30);
    assert_eq!(e["protocol"], json!(1));
    assert_eq!(e["event"], json!("ready"));
    assert_eq!(e["app_id"], json!("actuals-dashboard"));
    assert_eq!(e["mode"], json!("browser"));
    assert_eq!(e["pid"], json!(tool.child.id()));
    assert_eq!(e["reused"], json!(false));
    assert!(e["version"].is_string());
    let url = e["url"].as_str().unwrap().to_string();
    assert!(url.starts_with("http://127.0.0.1:") && url.ends_with('/') && url.matches('/').count() == 3, "入口だけ: {url}");
    assert!(!url.contains('?'));
    assert!(!url.contains(":8751/"), "固定ポートではない");
    let h = health(&url);
    assert_eq!((h["app_id"].clone(), h["pid"].clone(), h["ready"].clone()), (json!("actuals-dashboard"), json!(tool.child.id()), json!(true)));

    let (line, rc) = once(&home, &["--status"]);
    let st: J = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(rc, 0);
    assert_eq!((st["protocol"].clone(), st["state"].clone(), st["mode"].clone(), st["pid"].clone(), st["url"].clone()),
               (json!(1), json!("ready"), json!("browser"), json!(tool.child.id()), json!(url)));
    assert_eq!(once(&home, &["--status", "--text"]), (format!("ブラウザ版が使えます({url})\n"), 0));

    // 2 つ目（同じモード）: 動いている方の URL と pid で ready（reused）を出して 0 で終わる
    let mut second = start(&home, &["--browser", "--launcher-protocol", "1"], false);
    let r = second.event(30);
    assert_eq!((r["event"].clone(), r["reused"].clone(), r["url"].clone(), r["pid"].clone()), (json!("ready"), json!(true), json!(url), json!(tool.child.id())));
    assert!(second.wait_gone(10));
    assert_eq!(second.child.wait().unwrap().code(), Some(0));

    // 止める（処理中・未保存が無い）→ 0。プロセスも state.json も残らない
    let (line, rc) = once(&home, &["--stop"]);
    assert_eq!(rc, 0, "{line}");
    assert_eq!(line.lines().count(), 1);
    assert!(tool.wait_gone(15));
    for f in ["state.json", "web.lock", "server.json", "stop_request.json", "stop_reply.json"] {
        assert!(!home.runtime().join(f).exists(), "{f} が残った");
    }
    assert_eq!(once(&home, &["--status"]).1, 1);
}

/// 処理中（LAUNCHER_CONTRACT_TEST_BUSY）: --status は busy、--stop は 3 で止めない、--stop --force で止まる。
/// 標準出力を閉じても（ランチャーが先に終わった）ツールは止まらない
#[test]
fn busy_refuses_stop_until_forced() {
    let _g = one();
    let t = Tmp::new("contract-busy");
    let home = Paths::new(t.0.join("home"));
    let mut child = cli(&home, &["--browser", "--launcher-protocol", "1"]).env("LAUNCHER_CONTRACT_TEST_BUSY", "1")
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut r = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    r.read_line(&mut first).unwrap();
    let url = serde_json::from_str::<J>(&first).unwrap()["url"].as_str().unwrap().to_string();
    let mut tool = Tool { child, lines: std::sync::mpsc::channel().1 };
    let (line, rc) = once(&home, &["--status"]);
    assert_eq!(rc, 0);
    assert_eq!(serde_json::from_str::<J>(line.trim()).unwrap()["state"], json!("busy"));
    let (line, rc) = once(&home, &["--stop"]);
    assert_eq!(rc, 3, "{line}");
    assert!(line.contains("処理中"), "{line}");
    std::thread::sleep(Duration::from_millis(500));
    assert!(tool.child.try_wait().unwrap().is_none(), "強制でないのに止まった");
    // 標準出力を閉じる（ランチャーが先に終わった）。ツールは止まらず、次の答えを書いても落ちない
    drop(r);
    let (_, rc) = once(&home, &["--stop"]);
    assert_eq!(rc, 3);
    std::thread::sleep(Duration::from_millis(500));
    assert!(tool.child.try_wait().unwrap().is_none());
    assert_eq!(health(&url)["ready"], json!(true));
    let (line, rc) = once(&home, &["--stop", "--force"]);
    assert_eq!(rc, 0, "{line}");
    assert!(tool.wait_gone(30));
    assert!(!home.runtime().join("state.json").exists());
    assert!(!home.runtime().join("web.lock").exists());
}

/// 動いているのが別のモード（デスクトップ版）のとき、ブラウザ版は error（already_running_other_mode）を出して 0 以外で終わる
#[test]
fn other_mode_running_is_an_error() {
    let _g = one();
    let t = Tmp::new("contract-other");
    let home = Paths::new(t.0.join("home"));
    let mut lock = actuals::web::process::LocalLock::new(home.runtime().join("web.lock"), "desktop");
    lock.acquire().unwrap();
    let mut tool = start(&home, &["--browser", "--launcher-protocol", "1"], false);
    let e = tool.event(30);
    assert_eq!((e["event"].clone(), e["code"].clone(), e["mode"].clone()), (json!("error"), json!("already_running_other_mode"), json!("browser")));
    assert!(tool.wait_gone(10));
    assert_ne!(tool.child.wait().unwrap().code(), Some(0));
    lock.release();
}

fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64()
}

fn signal(app: &std::sync::Arc<WebApp>, tab: &str, dirty: bool, hidden: bool) {
    let host = format!("127.0.0.1:{}", app.port.load(std::sync::atomic::Ordering::Relaxed));
    let b = |v: bool| if v { "1" } else { "0" }.to_string();
    let r = handle(app, Req {
        method: "POST".into(), path: "/api/client/state".into(), query: String::new(),
        headers: vec![("Host".into(), host), ("X-Tool-Token".into(), app.token.clone()), ("X-Tab-Id".into(), tab.into()),
                      ("X-Tab-Dirty".into(), b(dirty)), ("X-Tab-Hidden".into(), b(hidden)), ("Content-Type".into(), "application/json".into())],
        body: b"{}".to_vec(),
    });
    assert_eq!(r.status, 200);
}

/// 15 秒ごとに見回って、終わる理由が出るまでの秒数（limit 秒までに出なければ None）
fn first_exit(app: &WebApp, t0: f64, limit: f64) -> Option<(f64, &'static str)> {
    let mut n = t0;
    while n < t0 + limit {
        n += 15.0;
        if let Some(w) = app.idle_check(n) {
            return Some((n - t0, w));
        }
    }
    None
}

/// 表の画面の合図が 3 分途切れたら閉じたとみなす。裏の画面は 3 分では終わらず 12 時間まで待つ。
/// 閉じた知らせ（bye）はいままでどおり 2 分の猶予。処理中・未保存なら、どれでも終わらない
#[test]
fn visible_and_hidden_pages() {
    let _g = one();
    let t = Tmp::new("contract-vis");
    let paths = Paths::new(t.0.join("home"));
    let half = 12.0 * 3600.0;

    // 表: 3 分で閉じたとみなす（その後すぐ終わる）
    let app = WebApp::new(paths.clone(), false);
    let t0 = now();
    signal(&app, "tab-a", false, false);
    let (sec, why) = first_exit(&app, t0, half + 3600.0).unwrap();
    assert_eq!(why, "closed");
    assert!(sec > PAGE_LAPSE_SEC && sec <= PAGE_LAPSE_SEC + 15.0, "{sec}");

    // 裏: 3 分では終わらない。12 時間の自動終了まで待つ
    let app = WebApp::new(paths.clone(), false);
    let t0 = now();
    signal(&app, "tab-b", false, true);
    let (sec, why) = first_exit(&app, t0, half + 3600.0).unwrap();
    assert_eq!(why, "idle");
    assert!(sec > half && sec <= half + 15.0, "{sec}");

    // 裏から表に戻った（合図が表）→ また 3 分の見切り
    let app = WebApp::new(paths.clone(), false);
    let t0 = now();
    signal(&app, "tab-c", false, true);
    signal(&app, "tab-c", false, false);
    assert_eq!(first_exit(&app, t0, half).unwrap().1, "closed");

    // 閉じた知らせ（bye）: いままでどおり 2 分の猶予（表でも裏でも）
    for hidden in [false, true] {
        let app = WebApp::new(paths.clone(), false);
        let t0 = now();
        signal(&app, "tab-d", false, hidden);
        app.bye("tab-d");
        let (sec, why) = first_exit(&app, t0, half).unwrap();
        assert_eq!(why, "closed");
        assert!(sec > CLOSED_GRACE_SEC && sec <= CLOSED_GRACE_SEC + 15.0, "{sec}");
    }

    // 未保存: 表でも裏でも、3 分・12 時間のどちらでも終わらない。--stop にも断る
    for hidden in [false, true] {
        let app = WebApp::new(paths.clone(), false);
        let t0 = now();
        signal(&app, "tab-e", true, hidden);
        assert_eq!(first_exit(&app, t0, half + 3600.0), None);
        assert!(app.stop_refusal().unwrap().contains("保存していない変更"));
        // 保存した（dirty が外れた）→ 止めてよい
        signal(&app, "tab-e", false, hidden);
        assert_eq!(app.stop_refusal(), None);
        assert_eq!(app.state_name(), "starting"); // ready 前（待ち受けを始めていない）
    }

    // 処理中（試験の印）: 閉じた知らせのあとも終わらない
    let app = WebApp::new(paths.clone(), false);
    app.test_busy.store(true, std::sync::atomic::Ordering::SeqCst);
    let t0 = now();
    signal(&app, "tab-f", false, false);
    app.bye("tab-f");
    assert_eq!(first_exit(&app, t0, half + 3600.0), None);
    assert!(app.stop_refusal().unwrap().contains("処理中"));
}

/// 閉じた画面の遅れて届いた合図（「閉じた」→「裏に回った」。届く順番が逆でも）では、開き直したと数えない。
/// 本当に戻ってきた画面（再読み込み・「戻る」は新しい番号になる）は開いていると数える
#[test]
fn closed_page_stays_closed() {
    let _g = one();
    let t = Tmp::new("contract-closed");
    let paths = Paths::new(t.0.join("home"));
    let half = 12.0 * 3600.0;
    let closes = |app: &WebApp, t0: f64| {
        let (sec, why) = first_exit(app, t0, half + 3600.0).expect("終わらない");
        assert_eq!(why, "closed");
        assert!(sec > CLOSED_GRACE_SEC && sec <= CLOSED_GRACE_SEC + 15.0, "{sec}");
    };
    // 閉じた → 裏に回った / 裏に回った → 閉じた / 合図より先に閉じた
    for order in ["bye-hidden", "hidden-bye", "bye-first"] {
        let app = WebApp::new(paths.clone(), false);
        let t0 = now();
        if order != "bye-first" {
            signal(&app, "p1", false, false);
        }
        if order == "hidden-bye" {
            signal(&app, "p1", false, true);
        }
        app.bye("p1");
        if order != "hidden-bye" {
            signal(&app, "p1", false, true);
            signal(&app, "p1", true, true); // 遅れて届いた「未保存」でも、もう無い画面
        }
        closes(&app, t0);
    }
    // 再読み込み・「戻る」: 新しい番号で合図が来る → 開いている。前の画面の遅れた合図は数えない
    let app = WebApp::new(paths.clone(), false);
    let t0 = now();
    signal(&app, "p1", false, false);
    app.bye("p1");
    signal(&app, "p2", false, true);
    signal(&app, "p1", false, true);
    assert_eq!(first_exit(&app, t0, half - 60.0), None);
    app.bye("p2");
    assert_eq!(first_exit(&app, now(), half).unwrap().1, "closed");
    // 2 つ開いて 1 つだけ閉じた: 終わらない。未保存・処理中が残っていても終わらない
    for dirty in [false, true] {
        let app = WebApp::new(paths.clone(), false);
        let t0 = now();
        signal(&app, "p1", false, false);
        signal(&app, "p2", dirty, true);
        app.bye("p1");
        signal(&app, "p1", false, true);
        assert_eq!(first_exit(&app, t0, half - 60.0), None);
    }
    let app = WebApp::new(paths.clone(), false);
    let t0 = now();
    signal(&app, "p1", false, false);
    let work = app.inflight();
    app.bye("p1");
    signal(&app, "p1", false, true);
    assert_eq!(first_exit(&app, t0, half + 3600.0), None);
    drop(work);
}

/// デスクトップ版の停止: 起動した直後・最小化から戻した直後は、画面の答えを少し（長くても 10 秒）待ってから決める
#[test]
fn stop_waits_for_the_page() {
    let _g = one();
    let t = Tmp::new("contract-wait");
    let paths = Paths::new(t.0.join("home"));
    std::fs::create_dir_all(paths.runtime()).unwrap();
    let ask = |app: &std::sync::Arc<WebApp>| {
        let _ = std::fs::remove_file(actuals::control::reply_file(&paths));
        actuals::control::write_json(&actuals::control::request_file(&paths), &json!({"id": "a", "force": false, "nonce": app.nonce}));
    };
    let reply = || actuals::control::read_json(&actuals::control::reply_file(&paths)).map(|r| r["code"].as_i64().unwrap());
    let sig = |app: &std::sync::Arc<WebApp>, tab: &str, dirty: bool| app.seen_with(tab, Some(dirty), Some(false));
    let t0 = now();

    // 起動した直後: 待つ → 画面が答えたら、すぐ止める
    let d = WebApp::new(paths.clone(), true);
    ask(&d);
    d.handle_stop_request_at(t0);
    d.handle_stop_request_at(t0 + 3.0);
    assert_eq!(reply(), None, "答えを待たずに決めた");
    sig(&d, "p1", false);
    d.handle_stop_request_at(t0 + 4.0);
    assert_eq!(reply(), Some(0));
    // 起動した直後: 画面が一度も動いていない → 入力は無いと分かるので 10 秒で止める
    let d = WebApp::new(paths.clone(), true);
    ask(&d);
    d.handle_stop_request_at(t0);
    d.handle_stop_request_at(t0 + 9.0);
    assert_eq!(reply(), None);
    d.handle_stop_request_at(t0 + 10.0);
    assert_eq!(reply(), Some(0));
    // 待っている間に未保存と分かった → 断る
    let d = WebApp::new(paths.clone(), true);
    ask(&d);
    d.handle_stop_request_at(t0);
    sig(&d, "p1", true);
    d.handle_stop_request_at(t0 + 1.0);
    assert_eq!(reply(), Some(3));
    // 処理中 → 待たずに断る
    let d = WebApp::new(paths.clone(), true);
    let work = d.inflight();
    ask(&d);
    d.handle_stop_request_at(t0);
    assert_eq!(reply(), Some(3));
    drop(work);

    // 動いていた画面の合図が古い（休んでいた）→ 待つ → 答えたら止める・答えなければ分からないので断る
    for answers in [true, false] {
        let d = WebApp::new(paths.clone(), true);
        sig(&d, "p1", false);
        let late = now() + PAGE_LAPSE_SEC + 60.0;
        ask(&d);
        d.handle_stop_request_at(late);
        assert_eq!(reply(), None);
        if answers {
            d.page_signal_at("p1", Some(false), Some(false), late + 2.0);
            d.handle_stop_request_at(late + 2.3);
            assert_eq!(reply(), Some(0));
        } else {
            d.handle_stop_request_at(late + 10.0);
            assert_eq!(reply(), Some(3));
        }
    }
    // 窓の画面は 1 つ: 読み直したら、前の画面の未保存は残さない（閉じた知らせが届かなくても）
    let d = WebApp::new(paths.clone(), true);
    sig(&d, "p1", true);
    sig(&d, "p2", false);
    sig(&d, "p1", true);
    assert_eq!(d.busy_reason(), None);
}

/// 表示の好みは <データの場所>\runtime\ui.json。最初の HTML にテーマを入れて返す。壊れていたら既定の表示
#[test]
fn ui_prefs_in_runtime() {
    let _g = one();
    let t = Tmp::new("contract-ui");
    let paths = Paths::new(t.0.join("home"));
    let app = WebApp::new(paths.clone(), false);
    let host = || format!("127.0.0.1:{}", app.port.load(std::sync::atomic::Ordering::Relaxed));
    let page = |app: &std::sync::Arc<WebApp>| {
        let r = handle(app, Req { method: "GET".into(), path: "/".into(), query: String::new(), headers: vec![("Host".into(), host())], body: vec![] });
        assert_eq!(r.status, 200);
        String::from_utf8(r.body).unwrap()
    };
    // 初めて: 既定の表示（テーマの指定なし）
    let html = page(&app);
    assert!(html.contains("<html lang=\"ja\">"), "{}", &html[..200]);
    assert!(html.contains("<meta name=\"app-ui\" content=\"{}\">"));
    let post = |body: J| handle(&app, Req {
        method: "POST".into(), path: "/api/ui".into(), query: String::new(),
        headers: vec![("Host".into(), host()), ("X-Tool-Token".into(), app.token.clone()), ("Content-Type".into(), "application/json".into())],
        body: body.to_string().into_bytes(),
    });
    assert_eq!(post(json!({"theme": "dark"})).status, 200);
    assert_eq!(post(json!({"cal": "taiyo"})).status, 200);
    assert_eq!(post(json!({"theme": "purple"})).status, 422);
    assert_eq!(post(json!({"cal": "x"})).status, 422);
    let file = paths.runtime().join("ui.json");
    assert_eq!(serde_json::from_str::<J>(&std::fs::read_to_string(&file).unwrap()).unwrap(), json!({"theme": "dark", "cal": "taiyo"}));
    assert!(std::fs::read_dir(paths.runtime()).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    // 次に開いた画面（新しいプロセス・別のポートでも）: テーマが最初の HTML に入っている
    let app2 = WebApp::new(paths.clone(), true);
    let r = handle(&app2, Req { method: "GET".into(), path: "/".into(), query: String::new(), headers: vec![("Host".into(), "app.localhost".into())], body: vec![] });
    let html = String::from_utf8(r.body).unwrap();
    assert!(html.contains("<html lang=\"ja\" data-theme=\"dark\">"));
    assert!(html.contains("content=\"{&quot;theme&quot;:&quot;dark&quot;,&quot;cal&quot;:&quot;taiyo&quot;}\""));
    // 壊れている・知らない値: 既定の表示で起動する
    std::fs::write(&file, "{壊れ").unwrap();
    assert!(page(&app).contains("<html lang=\"ja\">"));
    std::fs::write(&file, json!({"theme": "<script>", "cal": "genba"}).to_string()).unwrap();
    let html = page(&app);
    assert!(html.contains("<html lang=\"ja\">") && html.contains("&quot;cal&quot;:&quot;genba&quot;") && !html.contains("<script>\""));
}
