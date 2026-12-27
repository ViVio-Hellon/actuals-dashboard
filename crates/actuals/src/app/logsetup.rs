//! ログ（all-tools 日報複合ツールと同じ決まり。Python 版 logsetup.py の移植。同じ名前・同じ形で書く）。
//!
//! 【置き場所と名前】 <ログの出力パス>\actualsdashboard\
//!     actualsdashboard_<PC>_<YYYYMMDD>.log           動いた記録（全部。人が読む）
//!     actualsdashboard_記録_<PC>_<YYYYMMDD>.jsonl    出来事（1 行 1 件の JSON）
//!   決めていない・届かない時は、この PC のデータの場所の logs に同じ形で書く（ログが書けないことで止めない）。
//! 【前の形】 <ログの出力パス>\actuals-dashboard\actuals-dashboard_<PC>_<YYYYMMDD>.log（移さない・消さない・書かない）
//! 【常に残すもの】 起動・終了・処理の開始と終了（timed）・読込（loaded）・保存（saved）・エラー（record_error）・
//!   警告（warning）・操作（operation）
//! 【処理時間】 3 秒未満 INFO ／ 3・10・30 秒以上 WARNING。終わらない処理は 30 秒・10 分・その後 10 分ごとに「長引いています」
//! 【エラーの時】 日時・ツール名と版・PC・利用者・処理（入れ子）・種類・メッセージ・発生箇所・使っていたファイル・直前の処理。
//!   画面にはエラー番号（E yymmdd-HHMMSS-xx）を出す
//! 書くのは裏の 1 本のスレッド。届かなければ手元へ書き、5 分後にまた試す。パスワードは **** にする。
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Local, NaiveDate};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value as J};

use super::error::AppError;
use super::pyjson;

pub const TOOL_ID: &str = "actualsdashboard";
pub const TOOL_NAME: &str = "倉入実績集計";
pub const PREFIX: &str = "actualsdashboard_";
pub const EVENT_KIND: &str = "記録";
pub const LEGACY_DIR: &str = "actuals-dashboard";
pub const LEGACY_PREFIX: &str = "actuals-dashboard_";

pub const SLOW_STEPS: [(f64, &str); 3] = [(30.0, "30秒以上"), (10.0, "10秒以上"), (3.0, "3秒以上")];
pub const LONG_FIRST: f64 = 30.0;
pub const LONG_EVERY: f64 = 600.0;
const WATCH_INTERVAL: Duration = Duration::from_secs(5);

/// 処理時間の分け方と見張りの間隔（試験で短くする。Python 版の試験がモジュールの値を替えるのと同じ）
pub struct Tune {
    pub slow_steps: Vec<(f64, &'static str)>,
    pub long_first: f64,
    pub watch_interval: Duration,
}

static TUNE: Lazy<Mutex<Tune>> =
    Lazy::new(|| Mutex::new(Tune { slow_steps: SLOW_STEPS.to_vec(), long_first: LONG_FIRST, watch_interval: WATCH_INTERVAL }));

pub fn tune(f: impl FnOnce(&mut Tune)) {
    f(&mut TUNE.lock().unwrap());
}

pub fn reset_tune() {
    tune(|t| {
        t.slow_steps = SLOW_STEPS.to_vec();
        t.long_first = LONG_FIRST;
        t.watch_interval = WATCH_INTERVAL;
    });
}
const RETRY_SECONDS: f64 = 300.0;
const QUEUE_MAX: usize = 20000;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level {
    Info = 20,
    Warning = 30,
    Error = 40,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Info => "INFO",
            Level::Warning => "WARNING",
            Level::Error => "ERROR",
        }
    }
}

// ---------------------------------------------------------------- 名前
static UNSAFE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"[\\/:*?"<>|\s]+"#).unwrap());
static DAY: Lazy<Regex> = Lazy::new(|| Regex::new(r"_(\d{8})\.(?:log|jsonl)$").unwrap());

/// ファイル名に入れる PC 名（使えない字と空白は _）
pub fn safe(name: &str) -> String {
    let s = UNSAFE.replace_all(name, "_").trim_matches('_').to_string();
    if s.is_empty() { "PC".into() } else { s }
}

pub fn raw_pc_name() -> String {
    match std::env::var("COMPUTERNAME") {
        Ok(v) if !v.is_empty() => v,
        _ => gethostname::gethostname().to_string_lossy().to_string(),
    }
}

pub fn pc_name() -> String {
    safe(&raw_pc_name())
}

pub fn user_name() -> String {
    for k in ["USERNAME", "USER", "LOGNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    String::new()
}

/// <ログの出力パス>\actualsdashboard（出力パスの直下には置かない）
pub fn tool_dir(base: &Path) -> PathBuf {
    base.join(TOOL_ID)
}

pub fn text_name(pc: &str, day: NaiveDate) -> String {
    format!("{PREFIX}{}_{}.log", safe(pc), day.format("%Y%m%d"))
}

pub fn event_name(pc: &str, day: NaiveDate) -> String {
    format!("{PREFIX}{EVENT_KIND}_{}_{}.jsonl", safe(pc), day.format("%Y%m%d"))
}

/// このツールの、この PC のログ（フォルダ, glob）。新しい形が先、前の形が後
pub fn own_files(base: &Path, pc: &str) -> Vec<(PathBuf, String)> {
    let pc = glob::Pattern::escape(&safe(pc));
    vec![
        (tool_dir(base), format!("{PREFIX}{pc}_*.log")),
        (tool_dir(base), format!("{PREFIX}{EVENT_KIND}_{pc}_*.jsonl")),
        (base.join(LEGACY_DIR), format!("{LEGACY_PREFIX}{pc}_*.log")),
    ]
}

/// ログを読む・探す所（フォルダ, 名前の頭）。全 PC 分。ほかのツールの物は含めない
pub fn log_places(base: &Path) -> Vec<(PathBuf, String)> {
    vec![(tool_dir(base), PREFIX.into()), (base.join(LEGACY_DIR), LEGACY_PREFIX.into())]
}

fn file_day(p: &Path) -> Option<NaiveDate> {
    let name = p.file_name()?.to_string_lossy().to_string();
    let c = DAY.captures(&name)?;
    NaiveDate::parse_from_str(&c[1], "%Y%m%d").ok()
}

// ---------------------------------------------------------------- 秘密
static SECRETS: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));

/// 記録に出してはいけない文字（パスワード）を覚える。出てきたら **** にする
pub fn secret(value: &str) {
    if value.chars().count() >= 2 {
        SECRETS.lock().unwrap().insert(value.to_string());
    }
}

pub fn mask(text: &str) -> String {
    let mut t = text.to_string();
    for s in SECRETS.lock().unwrap().iter() {
        if t.contains(s.as_str()) {
            t = t.replace(s.as_str(), "****");
        }
    }
    t
}

// ---------------------------------------------------------------- 書く係（裏の 1 本）
enum Item {
    Text(NaiveDate, String),
    Event(NaiveDate, String),
    Cleanup(i64),
    Flush(std::sync::mpsc::Sender<()>),
}

struct WState {
    primary: Option<PathBuf>,
    local: PathBuf,
    pc: String,
    problem: String,
    failed_at: Option<Instant>,
    active: Option<PathBuf>,
}

struct Writer {
    tx: Mutex<Option<SyncSender<Item>>>,
    st: Mutex<WState>,
    dropped: AtomicU64,
}

static WRITER: Lazy<Writer> = Lazy::new(|| Writer {
    tx: Mutex::new(None),
    st: Mutex::new(WState { primary: None, local: PathBuf::from("logs"), pc: pc_name(), problem: String::new(), failed_at: None, active: None }),
    dropped: AtomicU64::new(0),
});

fn put(item: Item) {
    let tx = WRITER.tx.lock().unwrap().clone();
    if let Some(tx) = tx {
        if tx.try_send(item).is_err() {
            WRITER.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn bases(st: &WState) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = &st.primary {
        if st.failed_at.map(|t| t.elapsed().as_secs_f64() >= RETRY_SECONDS).unwrap_or(true) {
            out.push(p.clone());
        }
    }
    if out.is_empty() || st.local != out[0] {
        out.push(st.local.clone());
    }
    out
}

fn write_line(name_of: fn(&str, NaiveDate) -> String, day: NaiveDate, text: &str) {
    use std::io::Write;
    let (list, pc, primary, had_failed) = {
        let st = WRITER.st.lock().unwrap();
        (bases(&st), st.pc.clone(), st.primary.clone(), st.failed_at.is_some())
    };
    for base in list {
        let d = tool_dir(&base);
        let r = std::fs::create_dir_all(&d).and_then(|_| {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(d.join(name_of(&pc, day)))?;
            f.write_all(pyjson::text_mode(&text).as_bytes())
        });
        let mut st = WRITER.st.lock().unwrap();
        match r {
            Ok(()) => {
                if primary.as_ref() == Some(&base) && had_failed {
                    st.failed_at = None;
                    st.problem.clear();
                }
                st.active = Some(base);
                return;
            }
            Err(e) => {
                if primary.as_ref() == Some(&base) {
                    st.failed_at = Some(Instant::now());
                    st.problem = format!("{} に書けません（{}: {e}）。この PC の {} に書いています",
                                         tool_dir(&base).display(), io_kind(&e), tool_dir(&st.local).display());
                }
            }
        }
    }
}

fn io_kind(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        _ => "OSError",
    }
}

fn cleanup(keep_days: i64) {
    let limit = Local::now().date_naive() - chrono::Duration::days(keep_days.max(1));
    let (bases, pc) = {
        let st = WRITER.st.lock().unwrap();
        let mut b = vec![st.local.clone()];
        if let Some(p) = &st.primary {
            if p != &st.local {
                b.push(p.clone());
            }
        }
        (b, st.pc.clone())
    };
    for base in bases {
        for (folder, pattern) in own_files(&base, &pc) {
            let pat = folder.join(&pattern);
            let Ok(paths) = glob::glob(&pat.to_string_lossy()) else { continue };
            for p in paths.flatten() {
                let d = file_day(&p).or_else(|| {
                    std::fs::metadata(&p).and_then(|m| m.modified()).ok().map(|t| DateTime::<Local>::from(t).date_naive())
                });
                if let Some(d) = d {
                    if d < limit {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
        }
    }
}

fn writer_loop(rx: Receiver<Item>) {
    while let Ok(item) = rx.recv() {
        let _ = std::panic::catch_unwind(|| match item {
            Item::Text(d, t) => write_line(text_name, d, &t),
            Item::Event(d, t) => write_line(event_name, d, &t),
            Item::Cleanup(k) => cleanup(k),
            Item::Flush(tx) => {
                let _ = tx.send(());
            }
        });
    }
}

/// ここまでの記録を書き終えるまで待つ（試験・終了時）
pub fn flush(timeout: Duration) -> bool {
    if WRITER.tx.lock().unwrap().is_none() {
        return true;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    put(Item::Flush(tx));
    rx.recv_timeout(timeout).is_ok()
}

// ---------------------------------------------------------------- 操作番号・直前の記録
thread_local! {
    static OP: RefCell<String> = RefCell::new("-".into());
    static STACK: RefCell<Vec<Arc<Frame>>> = const { RefCell::new(Vec::new()) };
}

static RECENT: Lazy<Mutex<VecDeque<String>>> = Lazy::new(|| Mutex::new(VecDeque::with_capacity(40)));
static ACTIVE: Lazy<Mutex<HashMap<u64, Arc<Frame>>>> = Lazy::new(|| Mutex::new(HashMap::new()));
static FRAME_NO: AtomicU64 = AtomicU64::new(1);

pub fn new_operation_id() -> String {
    let oid = format!("{:06x}", rand::random::<u32>() & 0xffffff);
    set_operation(&oid);
    oid
}

pub fn set_operation(oid: &str) {
    OP.with(|o| *o.borrow_mut() = if oid.is_empty() { "-".into() } else { oid.into() });
}

pub fn current_operation() -> String {
    OP.with(|o| o.borrow().clone())
}

pub fn clear_operation() {
    set_operation("-");
}

pub fn new_error_ref() -> String {
    format!("E {}-{:02x}", Local::now().format("%y%m%d-%H%M%S"), rand::random::<u8>())
}

// ---------------------------------------------------------------- 情報
struct Info {
    version: String,
    started: Option<DateTime<Local>>,
    stopped: bool,
    stop_reason: String,
    mode: String,
}

static INFO: Lazy<Mutex<Info>> =
    Lazy::new(|| Mutex::new(Info { version: String::new(), started: None, stopped: false, stop_reason: String::new(), mode: String::new() }));

fn version() -> String {
    INFO.lock().unwrap().version.clone()
}

// ---------------------------------------------------------------- 記録の出口
fn thread_name() -> String {
    std::thread::current().name().map(|s| s.to_string()).unwrap_or_else(|| format!("{:?}", std::thread::current().id()))
}

fn asctime(t: DateTime<Local>) -> String {
    format!("{},{:03}", t.format("%Y-%m-%d %H:%M:%S"), t.timestamp_subsec_millis())
}

fn iso_ms(t: DateTime<Local>) -> String {
    t.format("%Y-%m-%dT%H:%M:%S%.3f").to_string()
}

pub struct Record<'a> {
    pub level: Level,
    pub logger: &'a str,
    pub message: String,
    pub event: Option<Map<String, J>>,
    pub full: bool,
    pub op: Option<String>,
    pub exc: Option<&'a AppError>,
}

/// ある名前（とその下）のロガーの INFO 以上を、画面の欄にも出す（Python 版の logging.Handler を足すのと同じ）
pub type Sink = Arc<Mutex<std::collections::VecDeque<String>>>;
static SINKS: Lazy<Mutex<Vec<(String, Sink, usize)>>> = Lazy::new(|| Mutex::new(Vec::new()));

pub fn add_sink(logger: &str, sink: Sink, maxlen: usize) {
    SINKS.lock().unwrap().push((logger.to_string(), sink, maxlen));
}

pub fn remove_sink(sink: &Sink) {
    SINKS.lock().unwrap().retain(|(_, s, _)| !Arc::ptr_eq(s, sink));
}

fn to_sinks(level: Level, logger: &str, message: &str) {
    if level < Level::Info {
        return;
    }
    let sinks = SINKS.lock().unwrap();
    for (name, sink, maxlen) in sinks.iter() {
        if logger == name || logger.starts_with(&format!("{name}.")) {
            let mut q = sink.lock().unwrap();
            q.push_back(format!("{} {}", Local::now().format("%H:%M:%S"), mask(message)));
            while q.len() > *maxlen {
                q.pop_front();
            }
        }
    }
}

/// 1 件の記録を、動いた記録（.log）と出来事（.jsonl）に書く
#[track_caller]
pub fn emit(rec: Record) {
    let loc = Location::caller();
    let now = Local::now();
    let op = rec.op.clone().unwrap_or_else(current_operation);
    let tname = thread_name();
    let text = mask(&format!("{} [{}] {} {}: {}", asctime(now), op, rec.level.name(), rec.logger, rec.message));
    let console = CONSOLE.get().copied().unwrap_or(false);
    if console {
        crate::control::err_line(&text); // 書けなくても止まらない
    }
    put(Item::Text(now.date_naive(), text + "\n"));
    to_sinks(rec.level, rec.logger, &rec.message);
    if !rec.full {
        let first = mask(&rec.message);
        let first = first.split('\n').next().unwrap_or("");
        let line: String = format!("{} [{}] {} {}: {}", now.format("%H:%M:%S"), tname, rec.level.name(), rec.logger, first)
            .chars().take(300).collect();
        let mut r = RECENT.lock().unwrap();
        if r.len() >= 40 {
            r.pop_front();
        }
        r.push_back(line);
    }
    if rec.event.is_none() && rec.level < Level::Warning {
        return;
    }
    let mut d = Map::new();
    d.insert("at".into(), json!(iso_ms(now)));
    d.insert("tool".into(), json!(TOOL_ID));
    d.insert("tool_name".into(), json!(TOOL_NAME));
    d.insert("version".into(), json!(version()));
    d.insert("pc".into(), json!(pc_name()));
    d.insert("user".into(), json!(user_name()));
    d.insert("pid".into(), json!(std::process::id()));
    d.insert("op".into(), json!(op));
    d.insert("thread".into(), json!(tname));
    d.insert("level".into(), json!(rec.level.name()));
    d.insert("logger".into(), json!(rec.logger));
    d.insert("where".into(), json!(format!("{}:{}", loc.file(), loc.line())));
    if let Some(ev) = rec.event {
        for (k, v) in ev {
            if !k.starts_with('_') {
                d.insert(k, v);
            }
        }
        if !d.contains_key("message") {
            d.insert("message".into(), json!(rec.message.split('\n').next().unwrap_or("")));
        }
    } else {
        d.insert("kind".into(), json!(if rec.level >= Level::Error { "エラー" } else { "警告" }));
        d.insert("message".into(), json!(rec.message));
        if let Some(e) = rec.exc {
            d.insert("error_type".into(), json!(e.type_name()));
            d.insert("error_message".into(), json!(e.message));
            d.insert("traceback".into(), json!(e.trace));
            for (k, v) in context() {
                d.insert(k, v);
            }
            if e.log_ref.get().is_none() {
                let r = new_error_ref();
                let _ = e.log_ref.set(r.clone());
                d.insert("ref".into(), json!(r));
            }
        } else if rec.level >= Level::Error {
            for (k, v) in context() {
                d.insert(k, v);
            }
        }
    }
    let line = mask(&pyjson::dumps_plain(&J::Object(d)));
    put(Item::Event(now.date_naive(), line + "\n"));
}

static CONSOLE: OnceLock<bool> = OnceLock::new();

#[track_caller]
pub fn info(logger: &str, message: impl Into<String>) {
    emit(Record { level: Level::Info, logger, message: message.into(), event: None, full: false, op: None, exc: None });
}

#[track_caller]
pub fn warning(logger: &str, message: impl Into<String>) {
    emit(Record { level: Level::Warning, logger, message: message.into(), event: None, full: false, op: None, exc: None });
}

#[track_caller]
pub fn error(logger: &str, message: impl Into<String>) {
    emit(Record { level: Level::Error, logger, message: message.into(), event: None, full: false, op: None, exc: None });
}

/// logging.exception と同じ（エラーの記録に種類・メッセージ・発生箇所・処理の文脈を付ける）
#[track_caller]
pub fn exception(logger: &str, message: impl Into<String>, e: &AppError) {
    emit(Record { level: Level::Error, logger, message: message.into(), event: None, full: false, op: None, exc: Some(e) });
}

/// log.warning(..., exc_info=True) と同じ（WARNING に、エラーの種類・メッセージ・発生箇所を付ける）
#[track_caller]
pub fn warning_exc(logger: &str, message: impl Into<String>, e: &AppError) {
    emit(Record { level: Level::Warning, logger, message: message.into(), event: None, full: false, op: None, exc: Some(e) });
}

#[track_caller]
fn ev(level: Level, logger: &str, message: String, kind: &str, fields: Map<String, J>) {
    let mut e = fields;
    e.insert("kind".into(), json!(kind));
    emit(Record { level, logger, message, event: Some(e), full: false, op: None, exc: None });
}

const LOG: &str = "actuals.log";

// ---------------------------------------------------------------- 処理の枠
pub struct Frame {
    pub name: String,
    pub kind: String,
    pub fields: Map<String, J>,
    pub quiet: bool,
    t0: Instant,
    started: DateTime<Local>,
    thread: String,
    op: String,
    inner: Mutex<FrameInner>,
}

struct FrameInner {
    files: Vec<String>,
    result: Map<String, J>,
    count: Option<i64>,
    next_warn: f64,
}

impl Frame {
    pub fn elapsed(&self) -> f64 {
        self.t0.elapsed().as_secs_f64()
    }

    /// 終わりの記録に足す（件数など）
    pub fn note(&self, k: &str, v: J) {
        self.inner.lock().unwrap().result.insert(k.into(), v);
    }

    pub fn set_count(&self, n: i64) {
        self.inner.lock().unwrap().count = Some(n);
    }

    pub fn use_path(&self, p: &str) {
        let mut i = self.inner.lock().unwrap();
        if !p.is_empty() && !i.files.iter().any(|f| f == p) {
            i.files.push(p.to_string());
        }
    }
}

/// いま動いている処理が使っているファイル・DB（エラーの時に残す）
pub fn using(path: impl AsRef<Path>) {
    let p = path.as_ref().to_string_lossy().to_string();
    STACK.with(|s| {
        if let Some(fr) = s.borrow().last() {
            fr.use_path(&p);
        }
    });
}

pub fn slow_label(seconds: f64) -> &'static str {
    let steps = TUNE.lock().unwrap().slow_steps.clone();
    for (limit, label) in steps {
        if seconds >= limit {
            return label;
        }
    }
    ""
}

/// Python の str(v)（ログの「k=v」）
pub fn py_str(v: &J) -> String {
    match v {
        J::Null => "None".into(),
        J::Bool(b) => if *b { "True".into() } else { "False".into() },
        J::String(s) => s.clone(),
        J::Number(_) => pyjson::dumps_plain(v),
        J::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        J::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("'{k}': {}", py_repr(x))).collect::<Vec<_>>().join(", ")),
    }
}

fn py_repr(v: &J) -> String {
    match v {
        J::String(s) => format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'")),
        other => py_str(other),
    }
}

pub fn fmt_fields(fields: &Map<String, J>) -> String {
    let items: Vec<String> = fields
        .iter()
        .filter(|(_, v)| !(v.is_null() || v.as_str() == Some("")))
        .map(|(k, v)| format!("{k}={}", py_str(v)))
        .collect();
    if items.is_empty() { String::new() } else { format!("（{}）", items.join(" ")) }
}

fn merged(parts: &[&Map<String, J>]) -> Map<String, J> {
    let mut m = Map::new();
    for p in parts {
        for (k, v) in p.iter() {
            m.insert(k.clone(), v.clone());
        }
    }
    m
}

#[derive(Default)]
pub struct Timed<'a> {
    pub kind: Option<&'a str>,
    pub files: Vec<String>,
    pub quiet: bool,
    pub fields: Map<String, J>,
    pub expected: Option<&'a dyn Fn(&AppError) -> bool>,
}

/// 処理の開始と終了を組で残し、処理時間を測る（quiet は「開始」を書かず、終了も 3 秒以上・失敗の時だけ）
#[track_caller]
pub fn timed<T>(name: &str, opts: Timed, f: impl FnOnce(&Frame) -> Result<T, AppError>) -> Result<T, AppError> {
    let fr = Arc::new(Frame {
        name: name.to_string(),
        kind: opts.kind.unwrap_or("処理").to_string(),
        fields: opts.fields.clone(),
        quiet: opts.quiet,
        t0: Instant::now(),
        started: Local::now(),
        thread: thread_name(),
        op: current_operation(),
        inner: Mutex::new(FrameInner { files: opts.files.iter().filter(|f| !f.is_empty()).cloned().collect(), result: Map::new(), count: None, next_warn: TUNE.lock().unwrap().long_first }),
    });
    let id = FRAME_NO.fetch_add(1, Ordering::Relaxed);
    STACK.with(|s| s.borrow_mut().push(fr.clone()));
    ACTIVE.lock().unwrap().insert(id, fr.clone());
    let fields = &opts.fields;
    if !opts.quiet {
        let mut e = fields.clone();
        e.insert("process".into(), json!(name));
        ev(Level::Info, LOG, format!("▶ {name} 開始{}", fmt_fields(fields)), "処理開始", e);
    }
    let out = f(&fr);
    let secs = fr.elapsed();
    let started = iso_ms(fr.started);
    let result = fr.inner.lock().unwrap().result.clone();
    match &out {
        Err(e) => {
            if e.expected() || opts.expected.map(|p| p(e)).unwrap_or(false) {
                let mut m = merged(&[fields, &result]);
                m.insert("process".into(), json!(name));
                m.insert("result".into(), json!("中断"));
                m.insert("seconds".into(), json!(round3(secs)));
                m.insert("started".into(), json!(started));
                m.insert("reason".into(), json!(format!("{}: {}", e.type_name(), e.message)));
                ev(Level::Warning, LOG, format!("■ {name} 中断 {secs:.2} 秒（{}: {}）", e.type_name(), e.message), "処理終了", m);
            } else {
                let r = record_error(e, "");
                let mut m = merged(&[fields, &result]);
                m.insert("process".into(), json!(name));
                m.insert("result".into(), json!("エラー"));
                m.insert("seconds".into(), json!(round3(secs)));
                m.insert("ref".into(), json!(r));
                m.insert("started".into(), json!(started));
                ev(Level::Error, LOG, format!("■ {name} 失敗 {secs:.2} 秒（{r} {}）", e.type_name()), "処理終了", m);
            }
        }
        Ok(_) => {
            let label = slow_label(secs);
            if !(opts.quiet && label.is_empty()) {
                let mut extra = merged(&[fields, &result]);
                if let Some(c) = fr.inner.lock().unwrap().count {
                    extra.insert("count".into(), json!(c));
                }
                let mut m = extra.clone();
                m.insert("process".into(), json!(name));
                m.insert("result".into(), json!("正常"));
                m.insert("seconds".into(), json!(round3(secs)));
                m.insert("slow".into(), json!(label));
                m.insert("started".into(), json!(started));
                let lv = if label.is_empty() { Level::Info } else { Level::Warning };
                let tag = if label.is_empty() { String::new() } else { format!(" [{label}]") };
                ev(lv, LOG, format!("■ {name} 終了 {secs:.2} 秒{tag}{}", fmt_fields(&extra)), "処理終了", m);
            }
        }
    }
    STACK.with(|s| {
        s.borrow_mut().pop();
    });
    ACTIVE.lock().unwrap().remove(&id);
    out
}

fn round3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

#[track_caller]
fn io(kind: &str, what: &str, target: &str, count: Option<i64>, seconds: f64, fields: Map<String, J>) {
    let label = slow_label(seconds);
    let n = count.map(|c| format!(" {} 件", crate::core::pyfmt::int_comma(c))).unwrap_or_default();
    let tag = if label.is_empty() { String::new() } else { format!(" [{label}]") };
    let mut m = fields.clone();
    m.insert("what".into(), json!(what));
    m.insert("target".into(), json!(target));
    m.insert("count".into(), count.map(|c| json!(c)).unwrap_or(J::Null));
    m.insert("seconds".into(), json!(round3(seconds)));
    m.insert("slow".into(), json!(label));
    let lv = if label.is_empty() { Level::Info } else { Level::Warning };
    ev(lv, LOG, format!("{kind} {what}: {target}{n} {seconds:.2} 秒{tag}{}", fmt_fields(&fields)), kind, m);
    using(target);
}

/// データ読み込み: 読込先・件数・処理時間
#[track_caller]
pub fn loaded(what: &str, target: impl AsRef<Path>, count: Option<i64>, seconds: f64, fields: Map<String, J>) {
    io("読込", what, &target.as_ref().to_string_lossy(), count, seconds, fields);
}

/// データ保存: 保存先・件数・処理時間
#[track_caller]
pub fn saved(what: &str, target: impl AsRef<Path>, count: Option<i64>, seconds: f64, fields: Map<String, J>) {
    io("保存", what, &target.as_ref().to_string_lossy(), count, seconds, fields);
}

/// 操作履歴（画面で押した主な操作）。パスワードなど秘密は渡さない
#[track_caller]
pub fn operation(action: &str, details: Map<String, J>) {
    let mut m = details.clone();
    m.insert("action".into(), json!(action));
    ev(Level::Info, LOG, format!("操作: {action}{}", fmt_fields(&details)), "操作", m);
}

/// 項目を並べる（fields!{"a" => 1, "b" => "x"} の代わり）
pub fn fields(pairs: &[(&str, J)]) -> Map<String, J> {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v.clone());
    }
    m
}

// ---------------------------------------------------------------- エラー
fn context() -> Map<String, J> {
    let st: Vec<Arc<Frame>> = STACK.with(|s| s.borrow().clone());
    let mut files: Vec<String> = Vec::new();
    for fr in &st {
        for f in &fr.inner.lock().unwrap().files {
            if !files.contains(f) {
                files.push(f.clone());
            }
        }
    }
    let procs: Vec<J> = st
        .iter()
        .map(|fr| {
            let mut m = Map::new();
            m.insert("name".into(), json!(fr.name));
            m.insert("elapsed".into(), json!(round3(fr.elapsed())));
            m.insert("started".into(), json!(iso_ms(fr.started)));
            for (k, v) in &fr.fields {
                m.insert(k.clone(), v.clone());
            }
            J::Object(m)
        })
        .collect();
    let recent: Vec<String> = {
        let r = RECENT.lock().unwrap();
        let n = r.len();
        r.iter().skip(n.saturating_sub(15)).cloned().collect()
    };
    let mut m = Map::new();
    m.insert("processes".into(), J::Array(procs));
    m.insert("process".into(), json!(st.iter().map(|f| f.name.clone()).collect::<Vec<_>>().join(" > ")));
    m.insert("files".into(), json!(files));
    m.insert("recent".into(), json!(recent));
    m
}

/// エラーを詳しく残し、エラー番号を返す（同じ失敗は 1 回だけ）
#[track_caller]
pub fn record_error(e: &AppError, place: &str) -> String {
    if let Some(r) = e.log_ref.get() {
        return r.clone();
    }
    let r = new_error_ref();
    let _ = e.log_ref.set(r.clone());
    let ctx = context();
    let mut lines = vec![
        format!("エラー {r}: {}: {}", e.type_name(), e.message),
        format!("  ツール: {TOOL_NAME}（{TOOL_ID}）版 {}  PC: {}  利用者: {}  pid: {}", version(), pc_name(), user_name(), std::process::id()),
    ];
    let proc_ = ctx["process"].as_str().unwrap_or("").to_string();
    lines.push(format!("  実行していた処理: {}", if !proc_.is_empty() { proc_ } else if !place.is_empty() { place.to_string() } else { "（処理の外）".into() }));
    for p in ctx["processes"].as_array().unwrap() {
        lines.push(format!("    - {}（{} から {} 秒）", py_str(&p["name"]), py_str(&p["started"]), py_str(&p["elapsed"])));
    }
    let files: Vec<String> = ctx["files"].as_array().unwrap().iter().map(py_str).collect();
    lines.push(format!("  使っていたファイル・DB: {}", if files.is_empty() { "（なし）".into() } else { files.join(", ") }));
    lines.push("  直前の処理:".into());
    let recent = ctx["recent"].as_array().unwrap();
    if recent.is_empty() {
        lines.push("    （記録なし）".into());
    }
    for x in recent {
        lines.push(format!("    {}", py_str(x)));
    }
    let tb = format!("Traceback（発生箇所）:\n{}\n{}: {}", e.trace, e.type_name(), e.message);
    lines.push(tb.trim_end().to_string());
    let mut m = ctx;
    m.insert("ref".into(), json!(r));
    m.insert("where".into(), json!(place));
    m.insert("error_type".into(), json!(e.type_name()));
    m.insert("error_message".into(), json!(e.message));
    m.insert("traceback".into(), json!(tb));
    m.insert("kind".into(), json!("エラー"));
    emit(Record { level: Level::Error, logger: LOG, message: lines.join("\n"), event: Some(m), full: true, op: None, exc: None });
    r
}

// ---------------------------------------------------------------- 起動・終了
pub fn started(mode: &str, fields: Map<String, J>) {
    {
        let mut i = INFO.lock().unwrap();
        i.started = Some(Local::now());
        i.stopped = false;
        i.mode = mode.into();
    }
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let mut m = fields.clone();
    m.insert("mode".into(), json!(mode));
    m.insert("runtime".into(), json!("rust"));
    m.insert("executable".into(), json!(exe));
    ev(Level::Info, LOG,
       format!("起動: {TOOL_NAME}（{TOOL_ID}）版 {}  モード {mode}  PC {}  利用者 {}  pid {}  実行 Rust 版{}", version(), pc_name(), user_name(),
               std::process::id(), fmt_fields(&fields)),
       "起動", m);
}

pub fn set_stop_reason(reason: &str) {
    INFO.lock().unwrap().stop_reason = reason.into();
}

pub fn stopped(rc: i32, reason: &str) {
    let (mode, reason, up) = {
        let mut i = INFO.lock().unwrap();
        if i.stopped || i.started.is_none() {
            return;
        }
        i.stopped = true;
        let r = if !reason.is_empty() { reason.to_string() } else if !i.stop_reason.is_empty() { i.stop_reason.clone() } else { "正常終了".into() };
        let up = (Local::now() - i.started.unwrap()).num_milliseconds() as f64 / 1000.0;
        (i.mode.clone(), r, up)
    };
    let lv = if rc == 0 { Level::Info } else { Level::Warning };
    ev(lv, LOG, format!("終了: {TOOL_NAME} 版 {}  モード {mode}  理由 {reason}  終了コード {rc}  稼働 {up:.1} 秒", version()), "終了",
       fields(&[("mode", json!(mode)), ("reason", json!(reason)), ("rc", json!(rc)), ("uptime", json!((up * 10.0).round() / 10.0))]));
    flush(Duration::from_secs(5));
}

/// プロセスを終える前（Python の atexit）
pub fn at_exit() {
    let need = {
        let i = INFO.lock().unwrap();
        i.started.is_some() && !i.stopped
    };
    if need {
        stopped(0, "プロセスの終了（終了の記録なし）");
    }
    flush(Duration::from_secs(3));
}

// ---------------------------------------------------------------- 見張り（終わらない処理）
fn watch() {
    loop {
        let iv = TUNE.lock().unwrap().watch_interval;
        std::thread::sleep(iv);
        let frames: Vec<Arc<Frame>> = ACTIVE.lock().unwrap().values().cloned().collect();
        for fr in frames {
            let secs = fr.elapsed();
            let fire = {
                let mut i = fr.inner.lock().unwrap();
                if secs >= i.next_warn {
                    i.next_warn = if i.next_warn < LONG_EVERY { LONG_EVERY } else { i.next_warn + LONG_EVERY };
                    Some(i.files.clone())
                } else {
                    None
                }
            };
            if let Some(files) = fire {
                let label = if secs >= 600.0 { "10分以上" } else { slow_label(secs) };
                let mut m = fr.fields.clone();
                m.insert("process".into(), json!(fr.name));
                m.insert("seconds".into(), json!(secs as i64));
                m.insert("slow".into(), json!(label));
                m.insert("started".into(), json!(iso_ms(fr.started)));
                m.insert("thread".into(), json!(fr.thread));
                m.insert("files".into(), json!(files));
                m.insert("kind".into(), json!("長引き"));
                emit(Record {
                    level: Level::Warning, logger: LOG,
                    message: format!("処理が長引いています: {} {} 秒経過 [{label}]（{} から。まだ終わっていません）", fr.name, secs as i64,
                                     fr.started.format("%H:%M:%S")),
                    event: Some(m), full: false, op: Some(fr.op.clone()), exc: None,
                });
            }
        }
    }
}

static WATCHER: OnceLock<()> = OnceLock::new();

/// 何度呼んでもよい（設定でログの出力パスを変えた時）
pub fn setup(log_dir: &str, fallback: &Path, console: bool, keep_days: i64, ver: &str) {
    if !ver.is_empty() {
        INFO.lock().unwrap().version = ver.into();
    }
    let _ = CONSOLE.set(console);
    let before = if WRITER.tx.lock().unwrap().is_some() { status()["wanted"].as_str().unwrap_or("").to_string() } else { String::new() };
    {
        let mut st = WRITER.st.lock().unwrap();
        st.primary = if log_dir.is_empty() { None } else { Some(PathBuf::from(log_dir)) };
        st.local = fallback.to_path_buf();
        st.problem.clear();
        st.failed_at = None;
    }
    {
        let mut tx = WRITER.tx.lock().unwrap();
        if tx.is_none() {
            let (t, rx) = sync_channel(QUEUE_MAX);
            *tx = Some(t);
            std::thread::Builder::new().name("log-writer".into()).spawn(move || writer_loop(rx)).ok();
        }
    }
    put(Item::Cleanup(keep_days));
    WATCHER.get_or_init(|| {
        std::thread::Builder::new().name("log-watch".into()).spawn(watch).ok();
    });
    let after = status()["wanted"].as_str().unwrap_or("").to_string();
    if !before.is_empty() && before != after {
        info(LOG, format!("ログの書き先を移しました: {before} → {after}"));
    }
}

/// 画面に出す: いま書いている所・名前・書けない理由・前の形のフォルダ
pub fn status() -> J {
    let st = WRITER.st.lock().unwrap();
    let base = st.active.clone().or_else(|| st.primary.clone()).unwrap_or_else(|| st.local.clone());
    let today = Local::now().date_naive();
    let wanted = st.primary.clone().unwrap_or_else(|| st.local.clone());
    let mut legacy: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for b in [&wanted, &st.local] {
        if seen.insert(b.clone()) && b.join(LEGACY_DIR).is_dir() {
            legacy.push(b.join(LEGACY_DIR).to_string_lossy().to_string());
        }
    }
    json!({"dir": tool_dir(&base).to_string_lossy(), "wanted": tool_dir(&wanted).to_string_lossy(),
           "text_file": text_name(&st.pc, today), "event_file": event_name(&st.pc, today),
           "problem": st.problem, "legacy": legacy, "tool_id": TOOL_ID})
}

pub fn active_dir() -> String {
    status()["dir"].as_str().unwrap_or("").to_string()
}

/// 取り付けた記録の口を外す（試験の後片付け）
pub fn detach() {
    flush(Duration::from_secs(5));
    let mut st = WRITER.st.lock().unwrap();
    st.primary = None;
    st.active = None;
    st.problem.clear();
    st.failed_at = None;
}

/// ファイルの更新日時（ログの一覧）
pub fn mtime_of(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}
