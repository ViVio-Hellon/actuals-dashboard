//! 「データ更新」の実行係（Python 版 actuals/rne_runner.py の UpdateRunner を移したもの）。
//!
//! 画面から押されたら別スレッドで動かし、進み具合（割合・いまの段階・SymNavi まわりのログ）を画面に返す。
//! SymNavi で取り出す中身（extract_rows）は symnavi.rs。
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::Local;
use serde_json::{json, Map, Value as J};

use super::error::{AppError, Result};
use super::logsetup;

const LOG: &str = "actuals.update";

/// 進み具合の知らせ（割合 0〜1、いまの段階）
/// 進み具合を知らせる口（割合, 文言）。SymNavi の小窓の見張りの糸からも呼ぶので、糸をまたいで持てる形
pub type Report = Arc<dyn Fn(Option<f64>, &str) + Send + Sync>;
pub type Job = Box<dyn FnOnce(Report) -> Result<Map<String, J>> + Send>;

#[derive(Default)]
struct St {
    started: Option<f64>,
    finished: Option<f64>,
    ok: Option<bool>,
    message: String,
    progress: f64,
    step: String,
    after: Map<String, J>,
    cancelled: bool,
    thread: bool,
}

pub struct UpdateRunner {
    st: Arc<Mutex<St>>,
    lines: logsetup::Sink,
    mu: Mutex<()>,
    /// 中断の時に子プロセス（SymNavi・cscript など）を終わらせる。戻り値は終わらせた数
    pub kill_children: fn() -> usize,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

impl Default for UpdateRunner {
    fn default() -> Self {
        UpdateRunner { st: Default::default(), lines: Arc::new(Mutex::new(VecDeque::new())), mu: Mutex::new(()), kill_children: || 0 }
    }
}

impl UpdateRunner {
    pub fn new(kill_children: fn() -> usize) -> UpdateRunner {
        UpdateRunner { kill_children, ..Default::default() }
    }

    pub fn running(&self) -> bool {
        let st = self.st.lock().unwrap();
        st.thread && st.ok.is_none()
    }

    pub fn cancelled(&self) -> bool {
        self.st.lock().unwrap().cancelled
    }

    pub fn status(&self) -> Map<String, J> {
        let st = self.st.lock().unwrap();
        let running = st.thread && st.ok.is_none();
        let lines: Vec<String> = self.lines.lock().unwrap().iter().cloned().collect();
        let tail = &lines[lines.len().saturating_sub(40)..];
        let elapsed = st.started.map(|s| (st.finished.unwrap_or_else(now) - s) as i64).unwrap_or(0);
        let mut m = Map::new();
        m.insert("running".into(), json!(running));
        m.insert("ok".into(), st.ok.map(|b| json!(b)).unwrap_or(J::Null));
        m.insert("message".into(), json!(st.message));
        m.insert("rc".into(), st.ok.map(|b| json!(if b { 0 } else { 1 })).unwrap_or(J::Null));
        m.insert("rc_text".into(), json!(st.message));
        m.insert("progress".into(), json!((st.progress * 100.0).round_ties_even() as i64));
        m.insert("step".into(), json!(st.step));
        m.insert("elapsed".into(), json!(elapsed));
        m.insert("lines".into(), json!(tail));
        m.insert("after".into(), J::Object(st.after.clone()));
        m
    }

    pub fn start(&self, job: Job) -> Result<()> {
        let _g = self.mu.lock().unwrap();
        if self.running() {
            return Err(AppError::internal("RuntimeError", "データ更新の実行中です。終わるまでお待ちください。"));
        }
        self.lines.lock().unwrap().clear();
        {
            let mut st = self.st.lock().unwrap();
            *st = St { started: Some(now()), step: "開始".into(), thread: true, ..Default::default() };
        }
        let st = self.st.clone();
        let lines = self.lines.clone();
        let op = logsetup::current_operation();
        std::thread::Builder::new().name("data-update".into()).spawn(move || run(st, lines, job, op)).map_err(AppError::from)?;
        Ok(())
    }

    pub fn cancel(&self) -> bool {
        if !self.running() {
            return false;
        }
        self.st.lock().unwrap().cancelled = true;
        let n = (self.kill_children)();
        logsetup::warning(LOG, format!("データ更新を中断しました（終了させた子プロセス: {n}）"));
        true
    }
}

fn run(st: Arc<Mutex<St>>, lines: logsetup::Sink, job: Job, op: String) {
    logsetup::set_operation(&op); // 押した時の操作番号のまま記録する
    logsetup::add_sink("actuals.symnavi", lines.clone(), 300);
    let st2 = st.clone();
    let lines2 = lines.clone();
    let report: Report = Arc::new(move |frac: Option<f64>, text: &str| {
        let mut s = st2.lock().unwrap();
        if let Some(f) = frac {
            s.progress = f.clamp(0.0, 1.0);
        }
        if !text.is_empty() && text != s.step {
            s.step = text.to_string();
            let mut q = lines2.lock().unwrap();
            q.push_back(format!("{} {}", Local::now().format("%H:%M:%S"), text));
            while q.len() > 300 {
                q.pop_front();
            }
        }
    });
    let st3 = st.clone();
    let cancelled = move |_: &AppError| st3.lock().unwrap().cancelled;
    let res = logsetup::timed("データ更新", logsetup::Timed { expected: Some(&cancelled), ..Default::default() }, |_| job(report.clone()));
    {
        let mut s = st.lock().unwrap();
        match res {
            Ok(after) => {
                s.after = after;
                s.ok = Some(true);
                s.message = "取り込みました".into();
            }
            Err(e) => {
                // 記録は timed が残した（中断は WARNING、ほかは ERROR とエラー番号）
                let r = e.log_ref.get().cloned().unwrap_or_default();
                let mut a = Map::new();
                a.insert("error".into(), json!(e.message));
                a.insert("ref".into(), json!(r));
                s.after = a;
                let msg = if s.cancelled { "中断しました".to_string() } else if !r.is_empty() { format!("{}（{r}）", e.message) } else { e.message.clone() };
                s.message = if msg.is_empty() { e.type_name() } else { msg };
                s.ok = Some(false);
            }
        }
        s.finished = Some(now());
    }
    logsetup::remove_sink(&lines);
    logsetup::clear_operation();
}
