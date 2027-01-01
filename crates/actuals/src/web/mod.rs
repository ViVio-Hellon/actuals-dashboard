//! 画面の API（Python 版 actuals/web/server.py を移したもの）。
//!
//! 要求 1 件を受けて応答 1 件を返す関数（handle）を 1 つだけ持ち、ブラウザ版（Axum で 127.0.0.1 に待ち受け）と
//! デスクトップ版（Tauri の窓の中の宛先。ポートを使わない）の両方がこれを通す。画面の処理・トークン・Host の確認・
//! エラーの形は、どちらの版でも同じ道を通る。
//!
//! 【安全】   127.0.0.1 だけで待ち受け、Host ヘッダーを確かめ、API には起動ごとのトークンを要求する。
//! 【エラー】 {"error": {"code", "message"}}（python-web-tools と同じ形）。予期しないものはエラー番号を付けてログへ。
//! 【放置】   画面をすべて閉じたら 2 分後、問い合わせが無いまま 12 時間（idle_exit_minutes）たったら終わる。
pub mod process;
pub mod serve;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use include_dir::{include_dir, Dir};
use rand::RngCore;
use serde_json::{json, Map, Value as J};

use crate::app::error::{AppError, Kind, Result};
use crate::app::logsetup::{self, py_str};
use crate::app::service::{Sel, Service};
use crate::app::settings::{app_info, Paths, APP_ID, EDITABLE, GROUPS};
use crate::app::{credentials, paths_check};

const LOG: &str = "actuals.web";

/// 画面の HTML・CSS・JS（exe に入れる。Python 版と同じファイル）
pub static STATIC: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/web/static");

/// デスクトップ版の画面の宛先（Windows の WebView2 は http://app.localhost）
pub const DESKTOP_HOSTS: [&str; 2] = ["app.localhost", "localhost"];

/// 操作履歴に残す POST（画面の名前, 残す項目）。パスワードなど秘密は入れない
pub const OPERATIONS: [(&str, &str, &[&str]); 18] = [
    ("/api/rne/run", "データ更新", &[]),
    ("/api/rne/cancel", "データ更新の中断", &[]),
    ("/api/import/sqlite", "取り込み（.sqlite3）", &["path"]),
    ("/api/import/paste", "取り込み（貼り付け）", &[]),
    ("/api/import/xls", "取り込み（xls）", &[]),
    ("/api/import/workbook", "旧ブックからの移行", &["path", "with_conditions"]),
    ("/api/local/move", "この PC に貯めた分を共有フォルダへ移す", &[]),
    ("/api/credentials", "SymNavi のログインの登録", &["id"]),
    ("/api/override", "手動訂正", &["lot", "grp", "reason"]),
    ("/api/conditions", "条件表の保存", &["rev", "note"]),
    ("/api/conditions/preview", "条件表の影響の確認", &["y", "m", "cal"]),
    ("/api/conditions/try", "条件表でロットを試す", &["lot"]),
    ("/api/conditions/export", "条件表の出力（.sqlite3）", &[]),
    ("/api/export", "CSV の書き出し", &["kind", "y", "m", "cal", "sel", "fy"]),
    ("/api/export/open", "書き出し先を開く", &[]),
    ("/api/paths/open", "フォルダを開く", &["path"]),
    ("/api/settings", "パスの設定の保存", &[]),
    ("/api/shutdown", "ツールの終了", &["force"]),
];
/// 入力のたびに来る確認は、遅い・失敗の時だけ残す
pub const QUIET_POSTS: [&str; 3] = ["/api/paths/check", "/api/client/state", "/api/ui"];

fn operation(path: &str) -> Option<(&'static str, &'static [&'static str])> {
    OPERATIONS.iter().find(|(p, _, _)| *p == path).map(|(_, l, k)| (*l, *k))
}

fn content_type(name: &str) -> &'static str {
    match Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn token_urlsafe(n: usize) -> String {
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for ch in b.chunks(3) {
        let v = ch.iter().enumerate().fold(0u32, |a, (i, x)| a | (*x as u32) << (16 - 8 * i));
        for k in 0..=ch.len() {
            out.push(A[((v >> (18 - 6 * k)) & 63) as usize] as char);
        }
    }
    out
}

// ---------------------------------------------------------------- 要求と応答
pub struct Req {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn header(&self, name: &str) -> String {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone()).unwrap_or_default()
    }
}

#[derive(Debug)]
pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Resp {
    fn new(status: u16, body: Vec<u8>, ctype: &str, extra: &[(&str, String)]) -> Resp {
        let mut headers = vec![
            ("Content-Type".to_string(), ctype.to_string()),
            ("Content-Length".to_string(), body.len().to_string()),
            ("Cache-Control".to_string(), "no-store".to_string()),
            ("X-Content-Type-Options".to_string(), "nosniff".to_string()),
            ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        ];
        headers.extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
        Resp { status, headers, body }
    }

    pub fn json(status: u16, v: &J) -> Resp {
        Resp::new(status, serde_json::to_vec(v).unwrap_or_default(), "application/json; charset=utf-8", &[])
    }

    fn text(status: u16, s: &str) -> Resp {
        Resp::new(status, s.as_bytes().to_vec(), "text/plain; charset=utf-8", &[])
    }

    fn err(status: u16, code: &str, message: &str, extra: &[(&str, J)]) -> Resp {
        let mut m = Map::new();
        m.insert("error".into(), json!({"code": code, "message": message}));
        for (k, v) in extra {
            m.insert(k.to_string(), v.clone());
        }
        Resp::json(status, &J::Object(m))
    }

    pub fn json_body(&self) -> J {
        serde_json::from_slice(&self.body).unwrap_or(J::Null)
    }
}

/// Python の urllib.parse.parse_qs（空の値は捨てる・+ は空白）
pub fn parse_qs(q: &str) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for part in q.split(['&', ';']) {
        if part.is_empty() {
            continue;
        }
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        if v.is_empty() {
            continue;
        }
        let dec = |s: &str| percent_encoding::percent_decode_str(&s.replace('+', " ")).decode_utf8_lossy().to_string();
        out.entry(dec(k)).or_default().push(dec(v));
    }
    out
}

fn user(m: impl Into<String>) -> AppError {
    AppError::new(Kind::UserError, m)
}

fn q1(q: &HashMap<String, Vec<String>>, k: &str) -> Option<String> {
    q.get(k).and_then(|v| v.first()).cloned()
}

/// Python の int(文字)（前後の空白・+ を許す）
fn py_int_text(s: &str) -> Option<i64> {
    let t = s.trim().replace('_', "");
    if t.is_empty() {
        return None;
    }
    t.parse::<i64>().ok()
}

fn q_int(q: &HashMap<String, Vec<String>>, key: &str, default: i64) -> Result<i64> {
    match q1(q, key) {
        None => Ok(default),
        Some(s) => py_int_text(&s).ok_or_else(|| user(format!("{key} の指定が不正です。"))),
    }
}

/// Python の int(値)（JSON の数・文字・真偽）。だめなら ValueError（Python 版も 500 になる）
fn py_int(v: &J) -> Result<i64> {
    match v {
        J::Number(n) => Ok(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64)),
        J::Bool(b) => Ok(*b as i64),
        J::String(s) => py_int_text(s).ok_or_else(|| AppError::new(Kind::ValueError, format!("invalid literal for int() with base 10: '{s}'"))),
        J::Null => Err(AppError::internal("TypeError", "int() argument must be a string, a bytes-like object or a real number, not 'NoneType'")),
        other => Err(AppError::internal("TypeError", format!("int() argument must be a string, a bytes-like object or a real number, not '{}'", py_type(other)))),
    }
}

fn py_type(v: &J) -> &'static str {
    match v {
        J::Array(_) => "list",
        J::Object(_) => "dict",
        _ => "object",
    }
}

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64() != Some(0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(J::Array(a)) => !a.is_empty(),
        Some(J::Object(o)) => !o.is_empty(),
    }
}

/// `int(d.get(k) or 0)`
fn int_or0(d: &Map<String, J>, k: &str) -> Result<i64> {
    if truthy(d.get(k)) { py_int(&d[k]) } else { Ok(0) }
}

/// `str(d.get(k) or "")`
fn str_or(d: &Map<String, J>, k: &str, default: &str) -> String {
    if truthy(d.get(k)) { py_str(&d[k]) } else { default.to_string() }
}

fn sel_of(v: Option<&J>) -> Result<Sel> {
    match v {
        None | Some(J::Null) => Ok(Sel::All),
        Some(J::String(s)) if s.is_empty() || s == "all" => Ok(Sel::All),
        Some(J::String(s)) => py_int_text(s).map(Sel::Group).ok_or_else(|| user("グループの指定が不正です。")),
        Some(J::Number(n)) => Ok(Sel::Group(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64))),
        Some(J::Bool(b)) => Ok(Sel::Group(*b as i64)),
        Some(_) => Err(user("グループの指定が不正です。")),
    }
}

// ---------------------------------------------------------------- 画面のサーバー
/// 画面（タブ・窓）ごとの最後の合図
#[derive(Clone, Copy)]
struct Tab {
    at: f64,
    /// 利用者が変えて、まだ保存していない
    dirty: bool,
    /// 最後の合図のとき裏にあった（ブラウザが休ませるので合図が止まっても閉じたとみなさない）
    hidden: bool,
}

/// 停止の頼みに答えるときの、画面の様子
enum PageAnswer {
    /// 最近の合図がある
    Known,
    /// 動いている画面がまだ無い（起動した直後・読み直しの途中）。入力は始まっていない
    NoPage,
    /// 前は動いていたのに、合図が途切れている。保存していない変更があるか分からない
    Silent,
}

const SILENT_REASON: &str = "画面が答えないため、保存していない変更があるか分かりません。止めませんでした。窓を確かめてください。";

struct Seen {
    last_seen: f64,
    tabs: HashMap<String, Tab>,
    /// 閉じた画面の番号。番号は画面を読み込むたびに新しくなるので、ここにあるものは二度と開かない
    /// （閉じた知らせのあとに「裏に回った」が届く・順番が逆に届くことがあり、それを開いた画面と数えない）
    gone: HashSet<String>,
    closed_at: Option<f64>,
    last_tick: Option<f64>,
}

/// 連携契約の状態（control.rs の state.json に書くもの）
struct Live {
    url: String,
    ready: bool,
    started_at: Instant,
    stopping: bool,
    watching: bool,
    last_written: String,
}

pub struct WebApp {
    pub paths: Paths,
    pub service: Arc<Service>,
    pub token: String,
    pub instance: String,
    pub info: J,
    pub port: AtomicU16,
    /// デスクトップ版（窓の中の宛先だけを受ける）
    pub desktop: bool,
    pub idle_exit_sec: f64,
    seen: Mutex<Seen>,
    pub shutdown_reason: Mutex<String>,
    /// 終わってよい時に呼ぶ（ブラウザ版: 待ち受けを止める。デスクトップ版: 窓を閉じる）
    pub on_shutdown: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// 停止の頼みを照らす合言葉（state.json と同じ）
    pub nonce: String,
    /// 契約の試験のときだけ処理中にする（LAUNCHER_CONTRACT_TEST_BUSY）
    pub test_busy: std::sync::atomic::AtomicBool,
    inflight: AtomicUsize,
    /// 画面の答えを待っている停止の頼み（頼み・受けた時刻）
    stop_wait: Mutex<Option<(J, f64)>>,
    live: Mutex<Live>,
}

pub const CLOSED_GRACE_SEC: f64 = 120.0;
pub const WATCH_SEC: u64 = 15;
pub const SLEEP_GAP_SEC: f64 = 90.0;
/// 表に出ていた画面からの合図がこれだけ途切れたら、その画面は閉じたとみなす（裏の画面は数えない）
pub const PAGE_LAPSE_SEC: f64 = 180.0;
/// 停止を頼まれたとき、画面の答えを待つ上限（起動した直後・最小化から戻した直後）
pub const STOP_PAGE_WAIT_SEC: f64 = 10.0;
/// デスクトップ版: 画面から合図が来なくても、これだけ経てば ready を出す
const DESKTOP_READY_FALLBACK: Duration = Duration::from_secs(20);

fn chars40(s: &str) -> String {
    s.chars().take(40).collect()
}

/// 処理中（書き出し・取り込みなど）の間だけ持つ
pub struct Inflight<'a>(&'a AtomicUsize);
impl Drop for Inflight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl WebApp {
    pub fn new(paths: Paths, desktop: bool) -> Arc<WebApp> {
        let info = app_info();
        let idle = info["server"]["idle_exit_minutes"].as_f64().unwrap_or(720.0) * 60.0;
        let mut hex = [0u8; 3];
        rand::thread_rng().fill_bytes(&mut hex);
        let instance = format!("{}-{}-{}", std::process::id(), now() as i64, hex.iter().map(|b| format!("{b:02x}")).collect::<String>());
        Arc::new(WebApp {
            service: Arc::new(Service::new(paths.clone())),
            paths,
            token: token_urlsafe(24),
            instance,
            info,
            port: AtomicU16::new(0),
            desktop,
            idle_exit_sec: idle,
            seen: Mutex::new(Seen { last_seen: now(), tabs: HashMap::new(), gone: HashSet::new(), closed_at: None, last_tick: None }),
            shutdown_reason: Mutex::new(String::new()),
            on_shutdown: Mutex::new(None),
            nonce: crate::control::random_id(),
            test_busy: std::sync::atomic::AtomicBool::new(crate::control::test_busy()),
            inflight: AtomicUsize::new(0),
            stop_wait: Mutex::new(None),
            live: Mutex::new(Live { url: String::new(), ready: false, started_at: Instant::now(), stopping: false, watching: false, last_written: String::new() }),
        })
    }

    pub fn mode(&self) -> &'static str {
        if self.desktop { process::MODE_DESKTOP } else { process::MODE_BROWSER }
    }

    pub fn seen(&self, tab: &str) {
        self.seen_with(tab, None, None);
    }

    /// 画面からの合図。dirty・hidden は分かる時だけ（None は前の値のまま）
    pub fn seen_with(&self, tab: &str, dirty: Option<bool>, hidden: Option<bool>) {
        self.page_signal_at(tab, dirty, hidden, now());
    }

    pub fn page_signal_at(&self, tab: &str, dirty: Option<bool>, hidden: Option<bool>, n: f64) {
        {
            let mut s = self.seen.lock().unwrap();
            let key = chars40(tab);
            if s.gone.contains(&key) {
                return; // 閉じた画面の、遅れて届いた合図
            }
            s.last_seen = n;
            if !key.is_empty() {
                if self.desktop && !s.tabs.contains_key(&key) {
                    // 窓の画面は 1 つ。新しい画面が来たら、前の画面は（閉じた知らせが届かなくても）もう無い
                    let before: Vec<String> = s.tabs.drain().map(|(k, _)| k).collect();
                    s.gone.extend(before);
                }
                let old = s.tabs.get(&key).copied();
                s.tabs.insert(key, Tab {
                    at: n,
                    dirty: dirty.unwrap_or(old.map(|t| t.dirty).unwrap_or(false)),
                    hidden: hidden.unwrap_or(old.map(|t| t.hidden).unwrap_or(false)),
                });
                s.closed_at = None;
            }
        }
        if self.desktop && !tab.is_empty() {
            self.ready_desktop_once();
        }
    }

    pub fn bye(&self, tab: &str) {
        let mut s = self.seen.lock().unwrap();
        let key = chars40(tab);
        s.tabs.remove(&key);
        if !key.is_empty() {
            s.gone.insert(key);
        }
        if s.tabs.is_empty() {
            s.closed_at = Some(now());
        }
    }

    pub fn inflight(&self) -> Inflight<'_> {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        Inflight(&self.inflight)
    }

    /// 終われない理由（処理中・未保存）。無ければ None
    pub fn busy_reason(&self) -> Option<String> {
        if self.test_busy.load(Ordering::SeqCst) {
            return Some("処理中です（契約確認の試験）。終わってから止めてください。".into());
        }
        if self.service.rne.running() {
            return Some("データ更新（SymNavi）の実行中です。終わってから止めてください。".into());
        }
        if self.inflight.load(Ordering::SeqCst) > 0 {
            return Some("処理中です（取り込み・書き出しなど）。終わってから止めてください。".into());
        }
        if self.seen.lock().unwrap().tabs.values().any(|t| t.dirty) {
            return Some("保存していない変更があります。画面で保存するか、変更をやめてから止めてください。".into());
        }
        None
    }

    /// 頼まれて止めてよいか（画面の答えを待たずに見る）。分からない時も止めてよくない
    pub fn stop_refusal(&self) -> Option<String> {
        self.busy_reason().or_else(|| match self.page_answer(now()) {
            PageAnswer::Silent => Some(SILENT_REASON.into()),
            _ => None,
        })
    }

    /// 保存していない変更の有無を、画面の最後の合図で決めてよいか（ブラウザ版は閉じた画面を見切るので、いつも決めてよい）
    fn page_answer(&self, n: f64) -> PageAnswer {
        let s = self.seen.lock().unwrap();
        if !self.desktop || s.tabs.values().any(|t| t.hidden || n - t.at <= PAGE_LAPSE_SEC) {
            PageAnswer::Known
        } else if s.tabs.is_empty() {
            PageAnswer::NoPage
        } else {
            PageAnswer::Silent
        }
    }

    /// 終わる理由（"closed" = 画面をすべて閉じた、"idle" = 長い時間問い合わせが無い）。処理中・未保存なら終わらない
    pub fn idle_check(&self, n: f64) -> Option<&'static str> {
        let busy = self.busy_reason().is_some();
        let mut s = self.seen.lock().unwrap();
        if let Some(t) = s.last_tick {
            if n - t > SLEEP_GAP_SEC {
                s.last_seen = n; // スリープから戻った。止まっていた間は数えない
                if s.closed_at.is_some() {
                    s.closed_at = Some(n);
                }
                for tab in s.tabs.values_mut() {
                    tab.at = n;
                }
            }
        }
        s.last_tick = Some(n);
        if busy {
            s.last_seen = n;
            return None;
        }
        // 表に出ていた画面の合図が 3 分途切れた: 閉じたとみなす（裏の画面・未保存の画面は残す）
        let before = s.tabs.len();
        s.tabs.retain(|_, t| t.hidden || t.dirty || n - t.at <= PAGE_LAPSE_SEC);
        if before > 0 && s.tabs.is_empty() {
            logsetup::info(LOG, "表に出ていた画面からの合図が 3 分途切れたので、閉じたとみなします");
            if n - s.last_seen > CLOSED_GRACE_SEC {
                return Some("closed");
            }
            s.closed_at = Some(n);
        }
        if let Some(c) = s.closed_at {
            if s.tabs.is_empty() && n - c > CLOSED_GRACE_SEC && n - s.last_seen > CLOSED_GRACE_SEC {
                return Some("closed");
            }
        }
        if self.idle_exit_sec > 0.0 && n - s.last_seen > self.idle_exit_sec {
            return Some("idle");
        }
        None
    }

    pub fn idle_watch(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::Builder::new().name("idle-watch".into()).spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(WATCH_SEC));
            if !me.shutdown_reason.lock().unwrap().is_empty() {
                return;
            }
            if let Some(why) = me.idle_check(now()) {
                logsetup::info(LOG, format!("終了します（{}）", if why == "closed" { "画面がすべて閉じられた" } else { "長時間の問い合わせ無し" }));
                me.request_shutdown(why);
                return;
            }
        }).ok();
    }

    pub fn request_shutdown(self: &Arc<Self>, reason: &str) {
        *self.shutdown_reason.lock().unwrap() = reason.to_string();
        let me = self.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            if me.service.rne.running() {
                me.service.rne.cancel(); // SymNavi・Excel を残さない
            }
            if let Some(f) = me.on_shutdown.lock().unwrap().as_ref() {
                f();
            }
        });
    }

    // ---------------------------------------------------------------- 連携契約（control.rs）の動いている側
    /// 起動を始めた（錠を握ったあと）。state.json を書き、停止の頼みを見回る
    pub fn begin_control(self: &Arc<Self>) {
        {
            let mut l = self.live.lock().unwrap();
            if l.watching {
                return;
            }
            l.watching = true;
        }
        let _ = std::fs::remove_file(crate::control::request_file(&self.paths));
        let _ = std::fs::remove_file(crate::control::reply_file(&self.paths));
        if self.test_busy.load(Ordering::SeqCst) {
            logsetup::info(LOG, "試験のため、起動直後から処理中として振る舞います（LAUNCHER_CONTRACT_TEST_BUSY）");
        }
        self.write_state();
        let me = self.clone();
        std::thread::Builder::new().name("control-watch".into()).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(300));
            if me.live.lock().unwrap().stopping {
                continue;
            }
            let fallback = {
                let l = me.live.lock().unwrap();
                me.desktop && !l.ready && l.started_at.elapsed() > DESKTOP_READY_FALLBACK
            };
            if fallback {
                me.ready_desktop_once();
            }
            if me.can_stop_now() {
                me.handle_stop_request();
            }
            me.write_state();
        }).ok();
    }

    /// ブラウザ版: 待ち受けが答えた → ready
    pub fn ready_browser(&self, url: &str) {
        {
            let mut l = self.live.lock().unwrap();
            l.url = url.into();
            l.ready = true;
        }
        self.write_state();
        crate::control::emit("ready", process::MODE_BROWSER, std::process::id(), json!({"url": url, "reused": false}));
    }

    fn ready_desktop_once(&self) {
        let fire = {
            let mut l = self.live.lock().unwrap();
            if l.watching && !l.ready {
                l.ready = true;
                true
            } else {
                false
            }
        };
        if fire {
            self.write_state();
            crate::control::emit("ready", process::MODE_DESKTOP, std::process::id(), json!({"reused": false}));
        }
    }

    pub fn state_name(&self) -> &'static str {
        if !self.live.lock().unwrap().ready { "starting" } else if self.busy_reason().is_some() { "busy" } else { "ready" }
    }

    fn write_state(&self) {
        let state = self.state_name();
        let url = self.live.lock().unwrap().url.clone();
        let pid = std::process::id();
        let v = json!({"app_id": APP_ID, "pid": pid, "started": process::proc_started(pid), "mode": self.mode(), "url": url,
                       "state": state, "nonce": self.nonce, "version": self.info.get("version").cloned().unwrap_or(J::Null)});
        let text = v.to_string();
        let mut l = self.live.lock().unwrap();
        if l.stopping || text == l.last_written {
            return;
        }
        if crate::control::write_json(&crate::control::state_file(&self.paths), &v) {
            l.last_written = text;
        }
    }

    /// 終わるときに state.json を片付ける（この exe が書いたものだけ）
    pub fn finish_control(&self) {
        let watching = {
            let mut l = self.live.lock().unwrap();
            l.stopping = true;
            l.watching
        };
        if !watching {
            return;
        }
        let f = crate::control::state_file(&self.paths);
        if let Some(v) = crate::control::read_json(&f) {
            if v["pid"].as_u64() == Some(std::process::id() as u64) {
                let _ = std::fs::remove_file(f);
            }
        }
    }

    /// 終わり方が決まるまで（起動の途中）は、停止の頼みを置いたまま待つ
    fn can_stop_now(&self) -> bool {
        let started = self.desktop || self.live.lock().unwrap().ready;
        started && self.on_shutdown.lock().unwrap().is_some()
    }

    /// --stop の頼みを 1 件処理する（画面の答えを待つ間は、次の見回りでもう一度見る）
    pub fn handle_stop_request(self: &Arc<Self>) {
        self.handle_stop_request_at(now());
    }

    pub fn handle_stop_request_at(self: &Arc<Self>, n: f64) {
        let req_file = crate::control::request_file(&self.paths);
        let mut wait = self.stop_wait.lock().unwrap();
        if let Some(req) = crate::control::read_json(&req_file) {
            let _ = std::fs::remove_file(&req_file);
            *wait = Some((req, n));
        }
        let Some((req, since)) = wait.clone() else { return };
        let id = req["id"].as_str().unwrap_or("").to_string();
        let force = req["force"].as_bool().unwrap_or(false);
        let reply = crate::control::reply_file(&self.paths);
        if req["nonce"].as_str() != Some(self.nonce.as_str()) {
            *wait = None;
            crate::control::write_json(&reply, &json!({"id": id, "code": 1, "message": "停止の頼みが、いま動いている倉入実績集計のものではありません。"}));
            return;
        }
        let refusal = if force {
            None
        } else if let Some(why) = self.busy_reason() {
            Some(why)
        } else {
            match self.page_answer(n) {
                PageAnswer::Known => None,
                // 時計が戻された時は待たない
                _ if (0.0..STOP_PAGE_WAIT_SEC).contains(&(n - since)) => return,
                PageAnswer::NoPage => None,
                PageAnswer::Silent => Some(SILENT_REASON.to_string()),
            }
        };
        *wait = None;
        drop(wait);
        if let Some(why) = refusal {
            logsetup::info(LOG, format!("停止の頼みを断りました: {why}"));
            crate::control::write_json(&reply, &json!({"id": id, "code": 3, "message": why}));
            return;
        }
        if force {
            if let Some(why) = self.busy_reason() {
                logsetup::warning(LOG, format!("強制終了の頼みを受けて終わります（{why}）"));
            } else {
                logsetup::info(LOG, "強制終了の頼みを受けて終わります");
            }
        } else {
            logsetup::info(LOG, "停止の頼みを受けて終わります");
        }
        crate::control::write_json(&reply, &json!({"id": id, "code": 0, "message": "終了します。"}));
        self.finish_control();
        self.request_shutdown(if force { "force" } else { "stop" });
    }

    fn host_ok(&self, req: &Req) -> bool {
        let host = req.header("Host").to_lowercase();
        if self.desktop {
            return DESKTOP_HOSTS.contains(&host.as_str()); // 窓の中の宛先だけ（ネットワークを通らない）
        }
        let p = self.port.load(Ordering::Relaxed);
        host == format!("127.0.0.1:{p}") || host == format!("localhost:{p}")
    }

    fn guard(&self, req: &Req, api: bool) -> Option<Resp> {
        if !self.host_ok(req) {
            return Some(Resp::text(403, "forbidden host"));
        }
        if api {
            use subtle::ConstantTimeEq;
            let t = req.header("X-Tool-Token");
            if !bool::from(t.as_bytes().ct_eq(self.token.as_bytes())) {
                return Some(Resp::err(403, "token", "画面の有効期限が切れました。ページを再読み込みしてください。", &[("reload", json!(true))]));
            }
        }
        let flag = |h: &str| match req.header(h).as_str() { "1" => Some(true), "0" => Some(false), _ => None };
        self.seen_with(&req.header("X-Tab-Id"), flag("X-Tab-Dirty"), flag("X-Tab-Hidden"));
        None
    }
}

/// 失敗を画面への応答に（Python 版 _handle の except の並びと同じ）
fn error_resp(e: &AppError, where_: &str) -> Resp {
    match &e.kind {
        Kind::UserError => Resp::err(422, "rejected", &e.message, &[]),
        Kind::Conflict => Resp::err(409, "stale", &e.message, &[("current", e.current.clone().unwrap_or(J::Null))]),
        Kind::SharedBusy => Resp::err(503, "busy", &e.message, &[]),
        Kind::SharedUnreachable => Resp::err(503, "unreachable", &e.message, &[]),
        Kind::SourceError | Kind::ImportError => Resp::err(422, "import", &e.message, &[]),
        Kind::SettingsError => Resp::err(409, "stale", &e.message, &[]),
        Kind::SettingsInputError => Resp::err(422, "rejected", &e.message, &[]),
        Kind::PathInputError => Resp::err(422, "path", &e.message, &[]),
        _ => {
            let r = logsetup::record_error(e, where_); // timed で記録済みなら同じ番号
            Resp::err(500, "unexpected", &format!("予期しないエラーが起きました（{r}）。ログに詳細があります: {}（{}: {}）",
                                                  logsetup::active_dir(), e.type_name(), e.message), &[])
        }
    }
}

/// 要求 1 件を処理する（ブラウザ版・デスクトップ版の共通の入口）
pub fn handle(app: &Arc<WebApp>, req: Req) -> Resp {
    let path = req.path.clone();
    if req.method == "GET" {
        if path == "/api/health" {
            if !app.host_ok(&req) {
                return Resp::text(403, "forbidden host");
            }
            return Resp::json(200, &json!({"app_id": APP_ID, "version": app.info.get("version").cloned().unwrap_or(J::Null),
                                           "pid": std::process::id(), "ready": true, "instance": app.instance,
                                           "running": app.service.rne.running()}));
        }
        if path.starts_with("/api/") {
            if let Some(r) = app.guard(&req, true) {
                return r;
            }
            let q = parse_qs(&req.query);
            let name = format!("画面の読み込み {path}");
            return run(app, &req, &name, true, |app| get(app, &path, &q));
        }
        if let Some(r) = app.guard(&req, false) {
            return r;
        }
        return static_file(app, &path);
    }
    if req.method == "POST" {
        if path == "/api/bye" {
            if !app.host_ok(&req) {
                return Resp::text(403, "forbidden host");
            }
            let data: Map<String, J> = if req.body.len() > 10000 { Map::new() } else {
                serde_json::from_slice::<J>(if req.body.is_empty() { b"{}" } else { &req.body }).ok().and_then(|j| j.as_object().cloned()).unwrap_or_default()
            };
            use subtle::ConstantTimeEq;
            let tok = data.get("token").filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default();
            if bool::from(tok.as_bytes().ct_eq(app.token.as_bytes())) {
                app.bye(&data.get("tab").filter(|v| truthy(Some(v))).map(py_str).unwrap_or_default());
            }
            return Resp::json(200, &json!({"ok": true}));
        }
        if let Some(r) = app.guard(&req, true) {
            return r;
        }
        let label = operation(&path).map(|o| o.0.to_string()).unwrap_or_else(|| path.clone());
        // 取り込み・書き出し・保存の間は、--stop に「処理中」と答える
        let _inflight = (operation(&path).is_some() && path != "/api/shutdown").then(|| app.inflight());
        if path == "/api/import/xls" {
            let q = parse_qs(&req.query);
            let name = q1(&q, "name").unwrap_or_else(|| "SymNavi の xls".into());
            let body = &req.body;
            return run(app, &req, &label, false, |app| {
                logsetup::operation(&label, logsetup::fields(&[("name", json!(name))]));
                if body.len() > 30_000_000 {
                    return Err(user("送信内容が大きすぎます。"));
                }
                Ok((200, app.service.import_xls(body, &name)?))
            });
        }
        let quiet = QUIET_POSTS.contains(&path.as_str());
        return run(app, &req, &label, quiet, |app| {
            if req.body.len() > 5_000_000 {
                return Err(user("送信内容が大きすぎます。"));
            }
            let raw: &[u8] = if req.body.is_empty() { b"{}" } else { &req.body };
            let d = match std::str::from_utf8(raw).ok().and_then(|s| serde_json::from_str::<J>(s).ok()) {
                Some(J::Object(m)) => m,
                _ => return Err(user("送信内容の形が不正です。")),
            };
            post(app, &path, &d)
        });
    }
    Resp::text(501, "unsupported method")
}

fn run(app: &Arc<WebApp>, req: &Req, name: &str, quiet: bool, f: impl FnOnce(&Arc<WebApp>) -> Result<(u16, J)>) -> Resp {
    logsetup::new_operation_id();
    let where_ = format!("{} {}{}", req.method, req.path, if req.query.is_empty() { String::new() } else { format!("?{}", req.query) });
    let out = logsetup::timed(name, logsetup::Timed { quiet, ..Default::default() }, |_| f(app));
    let resp = match out {
        Ok((status, v)) => Resp::json(status, &v),
        Err(e) => error_resp(&e, &where_),
    };
    logsetup::clear_operation();
    resp
}

fn static_file(app: &Arc<WebApp>, path: &str) -> Resp {
    let name = if path == "/" || path == "/index.html" { "index.html".to_string() } else { path.trim_start_matches('/').to_string() };
    if name.split('/').any(|p| p == ".." || p.is_empty()) || name.contains('\\') {
        return Resp::text(404, "not found");
    }
    let Some(f) = STATIC.get_file(&name) else { return Resp::text(404, "not found") };
    let mut body = f.contents().to_vec();
    if name == "index.html" {
        logsetup::info(LOG, format!("画面を開きました（{}）", if app.desktop { "デスクトップ版" } else { "ブラウザ版" }));
        let ui = read_ui(&app.paths);
        let theme = ui.get("theme").and_then(|v| v.as_str()).map(|t| format!(" data-theme=\"{t}\"")).unwrap_or_default();
        let ui_attr = J::Object(ui).to_string().replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;");
        let s = String::from_utf8_lossy(&body).replace("{{THEME_ATTR}}", &theme).replace("{{UI}}", &ui_attr).replace("{{TOKEN}}", &app.token).replace("{{INSTANCE}}", &app.instance)
            .replace("{{VERSION}}", &py_str(&app.info["version"])).replace("{{NAME}}", &py_str(&app.info["display_name"]));
        body = s.into_bytes();
    }
    let csp = format!("default-src 'self'; style-src 'self' 'unsafe-inline'; script-src 'self'; img-src 'self' data:; connect-src 'self'{}; frame-ancestors 'none'",
                      if app.desktop { " ipc: http://ipc.localhost" } else { "" });
    Resp::new(200, body, content_type(&name), &[("Content-Security-Policy", csp)])
}

// ---------------------------------------------------------------- 表示の好み（<データの場所>\runtime\ui.json）
pub fn ui_file(paths: &Paths) -> std::path::PathBuf {
    paths.runtime().join("ui.json")
}

/// 表示の好みの 1 つが正しいか（テーマ: light / dark、暦: 集計の暦）
fn ui_value_ok(key: &str, v: &J) -> bool {
    match (key, v.as_str()) {
        ("theme", Some(t)) => t == "light" || t == "dark",
        ("cal", Some(c)) => crate::app::service::CALENDARS.iter().any(|(k, _)| *k == c),
        _ => false,
    }
}

/// 読めない・壊れている時は空（既定の表示で起動する）
pub fn read_ui(paths: &Paths) -> Map<String, J> {
    let Some(J::Object(m)) = crate::control::read_json(&ui_file(paths)) else { return Map::new() };
    m.into_iter().filter(|(k, v)| ui_value_ok(k, v)).collect()
}

fn save_ui(paths: &Paths, d: &Map<String, J>) -> Result<J> {
    let mut ui = read_ui(paths);
    for (k, v) in d {
        if !ui_value_ok(k, v) {
            return Err(user("表示の設定の値が不正です。"));
        }
        ui.insert(k.clone(), v.clone());
    }
    if !crate::control::write_json(&ui_file(paths), &J::Object(ui.clone())) {
        logsetup::warning(LOG, format!("表示の設定を残せませんでした: {}", ui_file(paths).display()));
    }
    Ok(J::Object(ui))
}

/// 設定の画面に出す: どのファイルに保存されるか・最後に書いた時刻（パスワードの中身は出さない）
fn settings_files(app: &WebApp) -> J {
    let info = |p: &Path| -> J {
        let t = std::fs::metadata(p).and_then(|m| m.modified()).ok()
            .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M:%S").to_string()).unwrap_or_default();
        json!({"path": p.to_string_lossy(), "updated": t})
    };
    let old: Vec<String> = [app.paths.config().join("settings.json"), app.paths.config().join("credentials.json")]
        .iter().filter(|p| p.is_file()).map(|p| p.to_string_lossy().to_string()).collect();
    json!({"settings": info(&app.service.settings.file), "credentials": info(&app.paths.tool_config().join("credentials.json")), "old_local": old})
}

fn get(app: &Arc<WebApp>, path: &str, q: &HashMap<String, Vec<String>>) -> Result<(u16, J)> {
    let svc = &app.service;
    let cal = q1(q, "cal").unwrap_or_else(|| "genba".into());
    let y = || q_int(q, "y", 0).map(|v| v as i32);
    let m = || q_int(q, "m", 0).map(|v| v as i32);
    let ok = |v: J| Ok((200, v));
    match path {
        "/api/state" => {
            let mut st = svc.state()?.as_object().cloned().unwrap_or_default();
            st.insert("instance".into(), json!(app.instance));
            st.insert("log_dir".into(), json!(logsetup::active_dir()));
            ok(J::Object(st))
        }
        "/api/month" => {
            let sel = sel_of(q1(q, "sel").map(J::String).as_ref())?;
            ok(svc.month(y()?, m()?, &cal, sel)?)
        }
        "/api/cell" => {
            let g = q1(q, "g").unwrap_or_else(|| "all".into());
            let g = if g == "all" || g == "unclassified" { g } else {
                match sel_of(Some(&J::String(g)))? {
                    Sel::All => "all".into(),
                    Sel::Group(n) => n.to_string(),
                }
            };
            let day = q_int(q, "d", 0)?;
            let sh = q_int(q, "s", 0)?;
            ok(svc.cell_lots(y()?, m()?, &cal, &g, (day != 0).then_some(day as i32), (sh != 0).then_some(sh as i32))?)
        }
        "/api/year" => ok(svc.year(q_int(q, "fy", 0)? as i32, &cal)?),
        "/api/lot" => ok(svc.lot_detail(&q1(q, "lot").unwrap_or_default(), &cal)?),
        "/api/find" => ok(json!({"lots": svc.find_lots(&q1(q, "q").unwrap_or_default())?})),
        "/api/review" => ok(svc.review(y()?, m()?, &cal)?),
        "/api/conditions" => ok(svc.conditions(y()?, m()?, &cal)?),
        "/api/history" => ok(svc.history_summary()?),
        "/api/rne" => ok(J::Object(svc.rne.status())),
        "/api/fs" => {
            let exts: Vec<String> = q1(q, "ext").unwrap_or_default().split(',').filter(|e| !e.is_empty()).map(|e| e.to_lowercase()).collect();
            ok(paths_check::list_dir(&q1(q, "path").unwrap_or_default(), &exts)?)
        }
        "/api/settings" => {
            let fields: Vec<J> = EDITABLE.iter().map(|(k, g, lb, n, kd)| json!({"key": k, "group": g, "label": lb, "note": n, "kind": kd})).collect();
            let groups: Vec<J> = GROUPS.iter().map(|(k, v)| json!([k, v])).collect();
            ok(json!({"values": svc.settings.load(), "resolved": svc.conf(), "credentials": credentials::status(&app.paths),
                      "revision": svc.settings.revision(), "fields": fields, "groups": groups,
                      "data_dir": app.paths.base.to_string_lossy(), "log_dir": logsetup::active_dir(),
                      "log": logsetup::status(), "files": settings_files(app)}))
        }
        _ => Ok((404, json!({"error": {"code": "not_found", "message": "not found"}}))),
    }
}

fn post(app: &Arc<WebApp>, path: &str, d: &Map<String, J>) -> Result<(u16, J)> {
    let svc = &app.service;
    if let Some((label, keys)) = operation(path) {
        let mut detail = Map::new();
        for k in keys.iter() {
            match d.get(*k) {
                None | Some(J::Null) => {}
                Some(J::String(s)) if s.is_empty() => {}
                Some(v) => {
                    detail.insert(k.to_string(), v.clone());
                }
            }
        }
        if path == "/api/import/paste" {
            detail.insert("lines".into(), json!(str_or(d, "text", "").matches('\n').count()));
        }
        logsetup::operation(label, detail);
    }
    let ok = |v: J| Ok((200, v));
    let empty = J::Object(Map::new());
    let obj_or_empty = |k: &str| if truthy(d.get(k)) { d[k].clone() } else { empty.clone() };
    match path {
        "/api/local/move" => ok(svc.move_local_to_shared()?),
        "/api/import/sqlite" => ok(svc.import_sqlite(&str_or(d, "path", ""))?),
        "/api/import/paste" => ok(svc.import_paste(&str_or(d, "text", ""))?),
        "/api/import/workbook" => ok(svc.import_workbook(&str_or(d, "path", ""), truthy(d.get("with_conditions")))?),
        "/api/rne/run" => Ok((202, svc.run_update()?)),
        "/api/rne/cancel" => ok(svc.cancel_update()),
        "/api/credentials" => match credentials::save(&app.paths, &str_or(d, "id", ""), &str_or(d, "password", "")) {
            Err(e) if e.kind == Kind::ValueError => Err(user(e.message)),
            other => ok(other?),
        },
        "/api/override" => {
            let opt = |k: &str| -> Result<Option<i64>> {
                match d.get(k) {
                    None | Some(J::Null) => Ok(None),
                    Some(J::String(s)) if s.is_empty() => Ok(None),
                    Some(v) => py_int(v).map(Some),
                }
            };
            ok(svc.set_override(&str_or(d, "lot", ""), opt("grp")?, &str_or(d, "reason", ""), opt("seen")?)?)
        }
        "/api/conditions/preview" => ok(svc.preview_conditions(&obj_or_empty("conditions"), int_or0(d, "y")? as i32, int_or0(d, "m")? as i32, &str_or(d, "cal", "genba"))?),
        "/api/conditions" => ok(svc.save_conditions(&J::Object(d.clone()))?),
        "/api/conditions/export" => ok(svc.export_conditions()?),
        "/api/conditions/try" => ok(svc.try_lot(&obj_or_empty("conditions"), &str_or(d, "lot", ""), &str_or(d, "cal", "genba"))?),
        "/api/export" => {
            let kind = d.get("kind").map(py_str).unwrap_or_else(|| "None".into());
            ok(svc.export(&kind, int_or0(d, "y")? as i32, int_or0(d, "m")? as i32, &str_or(d, "cal", "genba"), sel_of(d.get("sel"))?, int_or0(d, "fy")? as i32)?)
        }
        "/api/export/open" => ok(svc.open_export_folder()?),
        "/api/paths/check" => {
            let v = d.get("values").and_then(|v| v.as_object()).cloned().unwrap_or_default();
            ok(paths_check::check_all(&v, &app.paths))
        }
        "/api/paths/open" => {
            if d.get("key").and_then(|k| k.as_str()) == Some("log_dir") {
                // ログは <出力パス>\actualsdashboard を開く（無ければ作る）
                let folder = paths_check::log_folder(&str_or(d, "path", ""), &app.paths);
                let _ = std::fs::create_dir_all(&folder);
                let f = folder.to_string_lossy().to_string();
                return ok(json!({"opened": paths_check::open_path(&f), "folder": f}));
            }
            ok(json!({"opened": paths_check::open_path(&str_or(d, "path", ""))}))
        }
        "/api/settings" => {
            let t0 = Instant::now();
            let values = d.get("values").and_then(|v| v.as_object()).cloned().unwrap_or_default();
            let (rev, lines) = svc.settings.save(&values, &str_or(d, "revision", ""))?;
            logsetup::saved("パスの設定", app.paths.config().join("settings.json"), Some(lines.len() as i64), t0.elapsed().as_secs_f64(), Map::new());
            if !lines.is_empty() {
                logsetup::info(LOG, format!("設定を保存しました:\n  {}", lines.join("\n  ")));
            }
            let s = svc.conf();
            let keep = s.get("log_keep_days").and_then(|v| v.as_f64()).filter(|x| *x != 0.0).unwrap_or(90.0) as i64;
            logsetup::setup(s.get("log_dir").and_then(|v| v.as_str()).unwrap_or(""), &app.paths.logs(), false, keep, "");
            let leftover = match svc.local_leftover() {
                Ok(v) => v,
                Err(e) => {
                    logsetup::exception(LOG, "この PC に貯めた分を確かめられません", &e); // 知らせるだけ。保存は済んでいる
                    J::Null
                }
            };
            ok(json!({"revision": rev, "leftover": leftover}))
        }
        "/api/ui" => ok(json!({"ui": save_ui(&app.paths, d)?})),
        "/api/client/state" => ok(json!({"ok": true})), // 合図は guard の seen_with で受け取り済み
        "/api/shutdown" => {
            if svc.rne.running() && !truthy(d.get("force")) {
                return Err(user("データ更新の実行中です。終わってから終了してください。"));
            }
            app.request_shutdown("user");
            ok(json!({"stopping": true}))
        }
        _ => Ok((404, json!({"error": {"code": "not_found", "message": "not found"}}))),
    }
}
