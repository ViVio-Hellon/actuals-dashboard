//! 連携契約 v1（ランチャー ⇔ 業務ツール）のツール側。見本 all-lines-graph-analysis の core/src/control.rs と同じ形。
//!
//! ```text
//! 動いている exe（デスクトップ版・ブラウザ版のどちらか 1 つ）
//!   <データの場所>\runtime\state.json         pid・起動時刻・モード・URL・状態（starting / ready / busy）・合言葉
//!   <データの場所>\runtime\stop_request.json  を 0.3 秒ごとに見る → stop_reply.json に 0 / 3 / 1 を書く
//! 別に起こした exe
//!   --status   state.json（pid と起動時刻を確かめる）で答える
//!   --stop     stop_request.json を置いて答えを待つ。--force の時だけ、答えが無い・終わらない時に落とす
//! ```
//! - デスクトップ版はポートを開かないので、停止の頼みは HTTP ではなくファイルで受ける（両モードで同じ通り道）
//! - 標準出力には通知・答えだけを書き、書けなくても止まらない（`println!` は使わない）
//! - web.lock・server.json は前の版と同じ形のまま（前の版の exe に戻してもそのまま動く）
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value as J};

use crate::app::logsetup;
use crate::app::settings::{app_info, Paths, APP_ID};
use crate::web::process;

pub const PROTOCOL: i64 = 1;
const LOG: &str = "actuals.control";

// ---------------------------------------------------------------- 標準出力・標準エラー（書けなくても止まらない）
pub fn out_line(text: &str) {
    let stdout = std::io::stdout();
    let mut l = stdout.lock();
    let _ = l.write_all(text.as_bytes());
    let _ = l.write_all(b"\n");
    let _ = l.flush();
}

pub fn err_line(text: &str) {
    let stderr = std::io::stderr();
    let mut l = stderr.lock();
    let _ = l.write_all(text.as_bytes());
    let _ = l.write_all(b"\n");
    let _ = l.flush();
}

static LAUNCHER: AtomicBool = AtomicBool::new(false);

/// --launcher-protocol 1 で起こされたか（ブラウザ・エラーの窓を自分で出さない）
pub fn launcher() -> bool {
    LAUNCHER.load(Ordering::SeqCst)
}

pub fn set_launcher(on: bool) {
    LAUNCHER.store(on, Ordering::SeqCst);
}

/// `--launcher-protocol N` を取り除く。N は 1 だけ受け付ける
pub fn split_launcher_args(args: &[String]) -> Result<(Vec<String>, bool), String> {
    let mut rest = Vec::new();
    let mut on = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let v = if a == "--launcher-protocol" {
            Some(it.next().cloned().ok_or_else(|| "--launcher-protocol の後に値がありません".to_string())?)
        } else {
            a.strip_prefix("--launcher-protocol=").map(str::to_string)
        };
        match v {
            Some(v) if v.trim() == "1" => on = true,
            Some(v) => return Err(format!("対応していない連携契約の版です: {v}（1 だけ使えます）")),
            None => rest.push(a.clone()),
        }
    }
    Ok((rest, on))
}

fn version() -> J {
    app_info().get("version").cloned().unwrap_or(J::Null)
}

/// ランチャーへの通知（JSON Lines）。ランチャー管理下のときだけ書く
pub fn emit(event: &str, mode: &str, pid: u32, extra: J) {
    if !launcher() {
        return;
    }
    let mut m = Map::new();
    m.insert("protocol".into(), json!(PROTOCOL));
    m.insert("event".into(), json!(event));
    m.insert("app_id".into(), json!(APP_ID));
    m.insert("mode".into(), json!(mode));
    m.insert("pid".into(), json!(pid));
    m.insert("version".into(), version());
    if let J::Object(x) = extra {
        m.extend(x);
    }
    out_line(&J::Object(m).to_string());
}

pub fn emit_error(mode: &str, code: &str, message: &str) {
    emit("error", mode, std::process::id(), json!({"code": code, "message": message}));
}

/// 試験のときだけ処理中にする（契約 §9。環境変数と --launcher-protocol 1 の両方が要る）
pub fn test_busy() -> bool {
    launcher() && std::env::var("LAUNCHER_CONTRACT_TEST_BUSY").map(|v| v.trim() == "1").unwrap_or(false)
}

// ---------------------------------------------------------------- 置き場所
pub fn state_file(paths: &Paths) -> PathBuf {
    paths.runtime().join("state.json")
}
pub fn request_file(paths: &Paths) -> PathBuf {
    paths.runtime().join("stop_request.json")
}
pub fn reply_file(paths: &Paths) -> PathBuf {
    paths.runtime().join("stop_reply.json")
}

/// 一時ファイルに書いてから名前を変える（読む側が書きかけを見ない）
pub fn write_json(path: &Path, v: &J) -> bool {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, serde_json::to_vec(v).unwrap_or_default()).is_err() {
        return false;
    }
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

pub fn read_json(path: &Path) -> Option<J> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

pub fn random_id() -> String {
    use rand::RngCore;
    let mut b = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// pid が、起動時刻 started のあのプロセスとして動いているか（番号の使い回し対策）
pub fn same_process(pid: u32, started: Option<f64>) -> bool {
    if pid == 0 || !process::pid_alive(pid) {
        return false;
    }
    match (started, process::proc_started(pid)) {
        (Some(s), Some(now)) => (now - s).abs() <= process::START_TOLERANCE_SEC,
        _ => true,
    }
}

// ---------------------------------------------------------------- 別に起こした exe の側
#[derive(Debug, Clone, Default)]
pub struct Seen {
    /// stopped / starting / ready / busy
    pub state: String,
    pub mode: Option<String>,
    pub pid: Option<u32>,
    pub started: Option<f64>,
    pub url: String,
    pub nonce: String,
}

/// いま動いているもの（state.json を pid・起動時刻で確かめる。無ければ web.lock）
pub fn seen(paths: &Paths) -> Seen {
    if let Some(v) = read_json(&state_file(paths)) {
        let pid = v["pid"].as_u64().unwrap_or(0) as u32;
        let started = v["started"].as_f64();
        if same_process(pid, started) {
            return Seen {
                state: v["state"].as_str().unwrap_or("starting").into(),
                mode: v["mode"].as_str().map(str::to_string),
                pid: Some(pid),
                started,
                url: v["url"].as_str().unwrap_or("").into(),
                nonce: v["nonce"].as_str().unwrap_or("").into(),
            };
        }
        // 前に落ちた残り
        let _ = std::fs::remove_file(state_file(paths));
        logsetup::info(LOG, "前の起動の状態ファイルが残っていたので片付けました（異常終了の後始末）");
    }
    let lock = process::read_json(&paths.runtime().join("web.lock"));
    if !lock.is_empty() && process::is_ours(&lock) {
        // 起動の途中（または状態ファイルを書かない前の版）
        return Seen {
            state: "starting".into(),
            mode: Some(lock.get("mode").and_then(|m| m.as_str()).unwrap_or(process::MODE_BROWSER).to_string()),
            pid: lock.get("pid").and_then(|p| p.as_u64()).map(|p| p as u32),
            started: lock.get("started").and_then(|s| s.as_f64()),
            ..Default::default()
        };
    }
    Seen { state: "stopped".into(), ..Default::default() }
}

/// 準備ができるまで待つ（2 つ目の起動）
pub fn wait_ready(paths: &Paths, limit: Duration) -> Seen {
    wait_until(paths, limit, |s| s.state != "starting")
}

fn wait_until(paths: &Paths, limit: Duration, ok: impl Fn(&Seen) -> bool) -> Seen {
    let t0 = Instant::now();
    loop {
        let s = seen(paths);
        if ok(&s) || t0.elapsed() > limit {
            return s;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn mode_label(mode: Option<&str>) -> &'static str {
    match mode {
        Some("browser") => "ブラウザ版",
        Some("desktop") => "デスクトップ版",
        _ => "",
    }
}

/// --status。(標準出力の 1 行, 終了コード 0 = 使える / 2 = 準備中 / 1 = 動いていない)
pub fn status(paths: &Paths, text: bool) -> (String, i32) {
    let s = seen(paths);
    let label = mode_label(s.mode.as_deref());
    let browser = s.mode.as_deref() == Some("browser");
    let (message, code) = match s.state.as_str() {
        "ready" if browser => (format!("ブラウザ版が使えます({})", s.url), 0),
        "ready" => (format!("{label}が使えます"), 0),
        "busy" if browser => (format!("ブラウザ版が使えます(処理中か、保存していない変更があります)({})", s.url), 0),
        "busy" => (format!("{label}が使えます(処理中か、保存していない変更があります)"), 0),
        "starting" => (format!("{}準備中です", if label.is_empty() { String::new() } else { format!("{label}の") }), 2),
        _ => ("動いていません".to_string(), 1),
    };
    if text {
        return (message, code);
    }
    let mut m = Map::new();
    m.insert("protocol".into(), json!(PROTOCOL));
    m.insert("app_id".into(), json!(APP_ID));
    m.insert("state".into(), json!(s.state));
    m.insert("mode".into(), json!(s.mode));
    m.insert("pid".into(), json!(s.pid));
    if browser && !s.url.is_empty() {
        m.insert("url".into(), json!(s.url));
    }
    m.insert("message".into(), json!(message));
    (J::Object(m).to_string(), code)
}

fn wait_gone(pid: u32, started: Option<f64>, limit: Duration) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < limit {
        if !same_process(pid, started) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    !same_process(pid, started)
}

/// 落としたあとの片付け（その pid が書いたものだけ）
fn tidy_after(paths: &Paths, pid: u32) {
    for f in ["web.lock", "server.json", "state.json"] {
        let p = paths.runtime().join(f);
        let owner = process::read_json(&p).get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if owner == pid || owner == 0 {
            let _ = std::fs::remove_file(p);
        }
    }
    let _ = std::fs::remove_file(request_file(paths));
}

fn force_kill(paths: &Paths, pid: u32, started: Option<f64>, label: &str, why: &str) -> (String, i32) {
    process::kill(pid);
    if wait_gone(pid, started, Duration::from_secs(10)) {
        tidy_after(paths, pid);
        logsetup::warning(LOG, format!("{label}を強制終了しました（pid {pid}。{why}）"));
        (format!("{label}を強制終了しました（{why}）。"), 0)
    } else {
        (format!("{label}を強制終了できませんでした（pid {pid}）。タスクマネージャーで 倉入実績集計.exe を終了してください。"), 1)
    }
}

/// 止める時の待ち時間（契約の試験・CI で縮められる）
pub struct StopTimes {
    /// 返事を待つ（動いている側が画面の答えを待つ 10 秒より長く）
    pub reply: Duration,
    /// 返事のあと、終わるのを待つ（上限。過ぎたら --force でなければ 1）
    pub gone: Duration,
}

impl Default for StopTimes {
    fn default() -> Self {
        StopTimes { reply: Duration::from_secs(15), gone: Duration::from_secs(30) }
    }
}

/// --stop。(標準出力の 1 行, 終了コード 0 = 止めた・動いていない / 3 = 処理中・未保存・確かめられない / 1 = 失敗)
pub fn stop(paths: &Paths, force: bool, times: &StopTimes) -> (String, i32) {
    // 起動の途中でも、頼みを置ける（状態ファイルがある）ようになったらすぐ頼む。待つのは動いている側
    let s = wait_until(paths, Duration::from_secs(if force { 3 } else { 10 }), |s| s.state != "starting" || !s.nonce.is_empty());
    if s.state == "stopped" {
        let had = ["web.lock", "server.json"].iter().any(|f| paths.runtime().join(f).exists());
        if had {
            for f in ["web.lock", "server.json", "stop_request.json", "stop_reply.json"] {
                let _ = std::fs::remove_file(paths.runtime().join(f));
            }
            logsetup::warning(LOG, "片付けました。Start.vbs で起動できます（--stop: 残っていた web.lock・server.json）");
            return ("倉入実績集計は動いていません。残っていたファイルを片付けました。".into(), 0);
        }
        return ("倉入実績集計は動いていません。".into(), 0);
    }
    let label = mode_label(s.mode.as_deref());
    let label = if label.is_empty() { "倉入実績集計" } else { label };
    let Some(pid) = s.pid else {
        return ("起動の途中で、止める相手を確かめられませんでした。少し待ってからもう一度止めてください。".into(), 1);
    };
    if s.nonce.is_empty() {
        // 状態ファイルが無い（起動の途中か、前の版）。保存していない変更があるか分からない
        if force {
            return force_kill(paths, pid, s.started, label, "状態を確かめられないため");
        }
        return (format!("{label}の状態を確かめられないため、止めませんでした（起動の途中か、前の版です）。少し待ってからもう一度止めるか、強制終了してください。"), 3);
    }
    let id = random_id();
    let _ = std::fs::remove_file(reply_file(paths));
    write_json(&request_file(paths), &json!({"id": id, "force": force, "nonce": s.nonce, "by": std::process::id()}));
    let t0 = Instant::now();
    let mut reply = None;
    while t0.elapsed() < times.reply {
        if let Some(r) = read_json(&reply_file(paths)) {
            if r["id"].as_str() == Some(id.as_str()) {
                let _ = std::fs::remove_file(reply_file(paths));
                reply = Some(r);
                break;
            }
        }
        if !same_process(pid, s.started) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let _ = std::fs::remove_file(request_file(paths));
    let msg = |r: &J, d: &str| r["message"].as_str().unwrap_or(d).to_string();
    match reply.as_ref().map(|r| r["code"].as_i64().unwrap_or(1)) {
        Some(3) => (msg(reply.as_ref().unwrap(), "処理中のため止めませんでした。"), 3),
        Some(0) => {
            if wait_gone(pid, s.started, times.gone) {
                logsetup::info(LOG, format!("{label}を止めました（pid {pid}{}）", if force { "・強制" } else { "" }));
                return (format!("{label}を終了しました。"), 0);
            }
            if force {
                return force_kill(paths, pid, s.started, label, "終了の手続きのあと終わらないため");
            }
            (format!("{label}は終了の手続きを始めましたが、{} 秒たっても終わっていません。少し待ってから --status で確かめてください（強制終了は --stop --force）。", times.gone.as_secs()), 1)
        }
        Some(_) => (msg(reply.as_ref().unwrap(), "止められませんでした。"), 1),
        None => {
            if !same_process(pid, s.started) {
                tidy_after(paths, pid);
                return (format!("{label}は終わっていました。"), 0);
            }
            if force {
                return force_kill(paths, pid, s.started, label, "答えないため");
            }
            (format!("{label}が答えないため、保存していない変更があるか分かりません。止めませんでした（強制終了するときは --stop --force）。"), 3)
        }
    }
}
