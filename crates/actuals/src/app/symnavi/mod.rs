//! SymNavi で RNE を実行して倉入実績を取り出す。Python 版 actuals/rne_runner.py の extract_rows と
//! actuals/symnavi/extract/symnavi.py（SymNaviExtractor）を移したもの。
//!
//! 旧 VBA の データ作成() の前半に相当する: SymNavi.exe を起動 → DDE [Open][Save BIFF][Close] → Temp.xls → 配列
//!
//! 受け取り方は Python 版と同じ順:
//!   1. 拡張 API（32 bit PowerShell + SymNaviA.dll。画面を使わない）
//!   2. だめなら SymNavi の画面に DDE（DDEML を直接）で命令し、保存させた xls を読む
//!   3. SymNavi が保存できなければ、旧 VBA と同じ Excel 経由（symnavi_dde.vbs）
//!   xls は Rust で読む。読めなければ ACE（xls_to_tsv.vbs）で読む
//!
//! 【移さなかったもの】Python 版の設定 symnavi.receive の clipboard / compare / api_compare（クリップボードで受け取る・
//! 受け取り方を取り比べて記録する試験用の道）。このツールでは receive は常に既定の api で、画面にも設定にも切り替える所が
//! 無く、通らない道だったため（RNEConverter から写した時のまま残っていた）。
pub mod dde;
pub mod naviapi;
pub mod procs;
pub mod tsv;
pub mod winwatch;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use chrono::Local;
use serde_json::{json, Value as J};

use self::dde::Dde;
use self::procs::{Proc, VbsRunner};
use self::winwatch::{Win, WindowWatcher};
use super::credentials::Cred;
use super::error::{AppError, Result};
use super::logsetup;
use super::runner::Report;
use crate::core::engine::Raw;
use crate::core::value::Value;

const LOG: &str = "actuals.symnavi.extract.symnavi";

pub const TAG: &str = "KURAIRE";
/// この秒数を過ぎても SymNavi の結果が届かなければ、画面で確認を促す（旧 VBA では 15〜30 秒ほど）
pub const SLOW_HINT_SEC: i64 = 35;

/// code はエラーコード（例: SYM-004 = SymNavi の結果が届かない）
#[derive(Debug, Clone)]
pub struct ExtractError {
    pub message: String,
    pub code: String,
    /// Python 版での例外の型（記録に残す名前）
    pub ty: &'static str,
}

impl ExtractError {
    pub fn new(message: impl Into<String>, code: &str) -> ExtractError {
        ExtractError { message: message.into(), code: code.into(), ty: "ExtractError" }
    }
    fn os(message: impl Into<String>) -> ExtractError {
        ExtractError { message: message.into(), code: String::new(), ty: "OSError" }
    }
}

impl From<ExtractError> for AppError {
    fn from(e: ExtractError) -> AppError {
        AppError::internal(e.ty, e.message)
    }
}

type R<T> = std::result::Result<T, ExtractError>;

/// SymNavi の設定（RNEConverter の SymNaviConfig と同じ値の意味）
#[derive(Clone, Debug)]
pub struct Config {
    pub exe: String,
    pub args: String,
    pub server: String,
    pub dde_app: String,
    pub dde_topic: String,
    pub sheet_name: String,
    pub startup_wait_sec: i64,
    pub dde_timeout_sec: i64,
    /// "python" = Windows の DDE を直接使う（Excel 不要）/ "excel" = 旧方式（見えない Excel 経由）
    pub dde_client: String,
    /// SymNavi に結果を保存させるフォルダ
    pub save_dir: String,
    /// 直接で SymNavi が保存できない時、旧 VBA と同じ Excel 経由に自動で切り替える
    pub excel_fallback: bool,
    /// SymNavi の [Save] の形式。BIFF = Excel 97-2003（旧 VBA と同じ）/ TXT / CSV
    pub save_format: String,
    /// 結果の受け取り方。api = 拡張 API（取り出せない RNE だけ file）/ file = 保存させた xls
    pub receive: String,
    pub reuse_session: bool,
    pub cscript_path: String,
    pub cscript_timeout_sec: f64,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            exe: r"C:\NAVICL\bin\SymNavi.exe".into(), args: "-d -u".into(), server: "NlmFaNgyNavd".into(), dde_app: "SymNavi".into(),
            dde_topic: "Macro".into(), sheet_name: "Page1".into(), startup_wait_sec: 20, dde_timeout_sec: 120, dde_client: "python".into(),
            save_dir: "{DATA}/work".into(), excel_fallback: true, save_format: "BIFF".into(), receive: "api".into(), reuse_session: true,
            cscript_path: r"C:\Windows\System32\cscript.exe".into(), cscript_timeout_sec: 900.0,
        }
    }
}

/// 今の RNE の小窓の記録
#[derive(Default, Clone)]
pub struct Dialog {
    pub text: String,
    pub error: String,
}

type Shared<T> = Arc<Mutex<T>>;

/// 1 回の実行の間、続けて使う SymNavi（プロセス・小窓の見張り・DDE の会話）
struct Session {
    proc: Option<Arc<Proc>>,
    watcher: Option<Arc<WindowWatcher<'static>>>,
    watch_thread: Option<std::thread::JoinHandle<()>>,
    api: Option<Box<dyn Dde>>,
    uses: usize,
    started: Instant,
    dialog: Shared<Dialog>,
    report: Shared<Option<Report>>,
    ready: bool,
}

impl Session {
    fn alive(&self) -> bool {
        // proc が None なのは試験（起動を差し替え）の時
        self.ready && self.proc.as_ref().map(|p| p.poll().is_none()).unwrap_or(true)
    }
}

/// 試験用: DDE の相手と SymNavi の起動を差し替える
pub type DdeFactory = Box<dyn Fn() -> std::result::Result<Box<dyn Dde>, dde::DdeError>>;

pub struct SymNaviExtractor {
    pub cfg: Config,
    cred: Cred,
    runner: VbsRunner,
    pub dde_factory: Option<DdeFactory>,
    /// 試験用: SymNavi を起動せず（proc なし）、窓の見張り・VBScript・拡張 API も使えないものとして動く（どの OS でも同じ動きに）
    pub offline: bool,
    saved: Option<(PathBuf, String)>,
    saved_enc: Option<String>,
    use_excel: bool,
    sess: Option<Session>,
    reuse_broken: bool,
    no_window: bool,
    marks: Vec<(String, Instant)>,
    api_tsv: HashMap<String, (PathBuf, usize, usize, J)>,
    api_failed: HashMap<String, String>,
}

/// "wait sec=5 limit=300 file=-1" → {"sec": "5", ...}
pub fn kv(line: &str) -> HashMap<String, String> {
    line.split_whitespace().filter_map(|p| p.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn int(v: Option<&String>) -> i64 {
    v.and_then(|s| s.parse().ok()).unwrap_or(0)
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn tail_chars(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    c[c.len().saturating_sub(n)..].iter().collect()
}

fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

pub fn wait_text(sec: i64, limit: i64, dialog: &Dialog, what: &str) -> String {
    let mut text = format!("{what}（{sec} 秒 / 上限 {limit} 秒）");
    if sec >= SLOW_HINT_SEC {
        // 旧 VBA では SIKALOT でも 15〜30 秒ほど。それを過ぎたら、止まっている可能性を知らせる
        text.push_str("。通常より時間がかかっています。タスクバーの SymNavi に確認画面が出ていないか見てください");
    }
    if !dialog.text.is_empty() {
        text.push('。');
        text.push_str(&dialog.text);
    }
    text
}

const WAITING: &str = "SymNavi の結果を待っています";
/// 普通に閉じるのを待つ秒数。強制終了すると Navigator サーバ側に接続が残り、しばらく次のログインができないことがある
const GRACEFUL_CLOSE_SEC: f64 = 10.0;
/// 画面が出るまでの待ちの上限（出ない作りの SymNavi だった場合に毎回長く待たないよう短めに）
const WINDOW_WAIT_MAX_SEC: i64 = 15;
/// 続けて使っている SymNavi に「開く」を送り直す上限
const REUSE_OPEN_WAIT_SEC: i64 = 15;
/// 保存の命令 1 回の待ち。長く待つと、SymNavi が小窓を出している間ずっと止まって見える
const SAVE_ACK_SEC: u32 = 15;
/// 保存の命令が断られた後、念のためファイルを待つ秒数
const NOT_ACCEPTED_GRACE_SEC: i64 = 3;
/// 保存の確認: ファイルを見る間隔と、大きさが変わらなければ書き終わりとみなす秒数
const FILE_POLL_SEC: f64 = 0.25;
const STABLE_SEC: f64 = 0.75;
const API_TIMEOUT_SEC: f64 = 900.0;
const BUSY_TITLES: [&str; 1] = ["処理中"];
/// エラーとみなす文言（OK だけの小窓でこれを含むもの）
pub const ERROR_WORDS: [&str; 6] = ["できません", "失敗", "エラー", "ありません", "不正", "誤り"];
/// この失敗の後は、同じ SymNavi を次の RNE にも使ってよい（SymNavi 自体は応答している）
const KEEP_SESSION_CODES: [&str; 4] = ["RNE-001", "SYM-006", "XLS-001", "TSV-001"];

/// SymNavi / Excel の小窓が出た時（見張りの糸から呼ばれる）。
/// - SymNavi の起動画面 → キャンセル
/// - SymNavi の「OK」だけの小窓 → 文言を記録して OK を押す。エラーの文言ならその RNE を失敗にする
///   （押さないと SymNavi は次の命令を受け付けず、画面に小窓が積み上がる）
/// - それ以外（はい / いいえ、広報メッセージ、Excel の小窓）は押さずに知らせる
pub fn on_dialog(w: &Win, watcher: &WindowWatcher, dialog: &Shared<Dialog>, report: &Shared<Option<Report>>) {
    let mask = |t: String| -> String {
        let mut t = t;
        for m in &watcher.mask {
            if m.chars().count() >= 2 {
                t = t.replace(m.as_str(), "<伏せ字>");
            }
        }
        t
    };
    let say = |text: &str| {
        let r = report.lock().unwrap().clone();
        if let Some(r) = r {
            r(None, text);
        }
    };
    if watcher.is_symnavi(w) {
        if watcher.dismiss_start_screen() {
            return;
        }
        let norm: Vec<String> = w.buttons.iter().map(|b| b.replace('Ｏ', "O").replace('Ｋ', "K").trim().to_uppercase()).collect();
        if !norm.is_empty() && norm.iter().all(|b| b == "OK") {
            let msg = { let m = mask(w.labels.join(" ")); if m.is_empty() { "（文言なし）".to_string() } else { m } };
            if winwatch::click_button(w.hwnd, &w.buttons[0]) {
                logsetup::warning(LOG, format!("SymNavi の小窓を記録して OK を押しました:「{msg}」"));
            }
            if ERROR_WORDS.iter().any(|k| msg.contains(k)) {
                let text = format!("SymNavi のエラー:「{msg}」");
                {
                    let mut d = dialog.lock().unwrap();
                    d.error = msg.clone();
                    d.text = text.clone();
                }
                say(&text);
            }
            return;
        }
    }
    let inside: String = head_chars(&w.labels.iter().chain(w.buttons.iter()).cloned().collect::<Vec<_>>().join(" / "), 200);
    let title = if w.title.is_empty() { "題名なし" } else { &w.title };
    let text = mask(format!("{} に小窓「{title}」{}が出ています。タスクバーから開いて内容を確認してください",
                            if watcher.is_symnavi(w) { "SymNavi" } else { "Excel" }, if inside.is_empty() { String::new() } else { format!("（{inside}）") }));
    dialog.lock().unwrap().text = text.clone();
    say(&text);
}

impl SymNaviExtractor {
    pub fn new(cfg: Config, cred: Cred, work: &Path) -> SymNaviExtractor {
        let runner = VbsRunner { offline: false, path: cfg.cscript_path.clone(), timeout_sec: cfg.cscript_timeout_sec, work: work.to_path_buf() };
        SymNaviExtractor {
            cfg, cred, runner, dde_factory: None, offline: false, saved: None, saved_enc: None, use_excel: false, sess: None,
            reuse_broken: false, no_window: false, marks: vec![], api_tsv: HashMap::new(), api_failed: HashMap::new(),
        }
    }

    /// 窓の見張りを使うか（Windows で、試験の offline でない時）
    fn windows(&self) -> bool {
        !self.offline && winwatch::available()
    }

    /// 旧 VBA: MYEXE & " " & "-d -u" & """ID"",""PASS"",""SRV"""  → -u の直後に引用符付きの 3 値
    fn command_line(&self) -> String {
        format!("\"{}\" {}\"{}\",\"{}\",\"{}\"", self.cfg.exe, self.cfg.args, self.cred.id, self.cred.pass, self.cfg.server)
    }

    /// ログ用。ID とパスワードは残さない
    pub fn shown_command(&self) -> String {
        format!("\"{}\" {}\"<ID>\",\"****\",\"{}\"", self.cfg.exe, self.cfg.args, self.cfg.server)
    }

    fn start(&self) -> R<Proc> {
        if !Path::new(&self.cfg.exe).exists() {
            return Err(ExtractError::new(format!("SymNavi が見つかりません: {}", self.cfg.exe), "SYM-001"));
        }
        logsetup::info(LOG, format!("SymNavi 起動: {}", self.shown_command()));
        // 作業フォルダは SymNavi のインストール先（bin）にする。SymNavi は bin の雛形・設定（RNE.XLS、Rne.ini など）を使うことがある
        let parent = Path::new(&self.cfg.exe).parent().filter(|p| p.is_dir()).map(|p| p.to_path_buf());
        logsetup::info(LOG, format!("SymNavi の作業フォルダ: {}", parent.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|| "None".into())));
        procs::start_minimized(&self.command_line(), parent.as_deref()).map_err(|e| ExtractError::os(format!("SymNavi を起動できません: {e}")))
    }

    fn stop(proc: Option<&Arc<Proc>>) {
        let Some(proc) = proc else { return };
        if proc.poll().is_none() {
            let sent = winwatch::post_close(proc.pid) > 0;
            let mut how = "普通に閉じました".to_string();
            if proc.wait(if sent { GRACEFUL_CLOSE_SEC } else { 0.1 }).is_none() {
                how = if sent { format!("閉じる指示に {} 秒応答がないため強制終了しました", GRACEFUL_CLOSE_SEC as i64) } else { "強制終了しました".into() };
                proc.kill();
                if proc.wait(10.0).is_none() {
                    proc.kill();
                    proc.wait(5.0);
                }
            }
            logsetup::info(LOG, format!("SymNavi: {how}"));
        }
        procs::unregister(proc.pid);
        logsetup::info(LOG, format!("SymNavi 終了 rc={}", proc.returncode()));
        // 名前（SymNavi.exe）での一括強制終了はしない。利用者が自分で開いている SymNavi まで落とすため
    }

    /// SymNavi の画面が出る（起動・ログインが進む）まで命令を待つ。Windows 以外・画面が出ない作りなら 1 秒だけ待つ
    fn wait_window(&mut self, proc: &Arc<Proc>, watcher: &WindowWatcher, report: &Report) {
        if !winwatch::available() || self.no_window {
            dde::sleep(1.0);
            return;
        }
        let limit = self.cfg.startup_wait_sec.min(WINDOW_WAIT_MAX_SEC);
        let t0 = Instant::now();
        let p2 = proc.clone();
        let r2 = report.clone();
        let found = watcher.wait_symnavi(limit as f64, &move || p2.poll().is_some(), &move |s: f64| {
            r2(Some(0.02 + 0.03 * (s / limit.max(1) as f64).min(1.0)), &format!("SymNavi の画面が出るのを待っています（{} 秒 / {limit} 秒）", s as i64));
        });
        if found {
            // 起動直後の命令は SymNavi が断る（NOTPROCESSED）が、その時は送り直すので長くは待たない
            logsetup::info(LOG, format!("SymNavi の画面が出ました（{:.1} 秒）。0.5 秒おいてから命令を送ります", t0.elapsed().as_secs_f64()));
            dde::sleep(0.5);
        } else if proc.poll().is_some() {
            logsetup::warning(LOG, format!("SymNavi が {:.1} 秒で終了しました（rc={}）。このまま接続を試みます", t0.elapsed().as_secs_f64(), proc.returncode()));
        } else {
            self.no_window = true;
            logsetup::warning(LOG, format!("SymNavi の画面が {limit} 秒出ませんでした。このまま命令を送ります（以降の RNE では待ちません）"));
        }
    }

    /// ツールが作った Excel が残っていれば終了させる（cscript を止めると Excel だけ残るため）
    fn close_excel(pid: u32) {
        if pid == 0 {
            return;
        }
        procs::wait_gone(pid, 3.0); // VBScript が自分で閉じるのを最大 3 秒待つ
        procs::kill_pid(pid);
        procs::OWNED_EXCEL.lock().unwrap().remove(&pid);
    }

    /// 旧方式: symnavi_dde.vbs が見えない Excel を作り、Excel の DDEExecute で命令を送る
    fn dde_via_excel(&mut self, rne: &Path, xls: &Path, report: &Report, dialog: &Shared<Dialog>, excel: &mut u32) -> R<()> {
        let proc = self.sess.as_ref().and_then(|s| s.proc.clone());
        let (startup, timeout) = (self.cfg.startup_wait_sec, self.cfg.dde_timeout_sec);
        let rne_name = name_of(rne);
        let mut on_line = |line: &str| -> R<()> {
            // symnavi_dde.vbs の出力を、画面に出す日本語と % に写す
            let d = dialog.lock().unwrap().clone();
            if !d.error.is_empty() {
                // SymNavi がエラーの小窓を出した（ツールが記録して OK 済み）。待ち続けても結果は来ない
                return Err(ExtractError::new(format!("SymNavi がエラーを表示しました:「{}」（Excel 経由）", d.error), "SYM-006"));
            }
            let k = kv(line);
            if line.starts_with("excel hwnd=") {
                let pid = winwatch::pid_of_hwnd(int(k.get("hwnd")) as isize);
                if pid != 0 {
                    *excel = pid;
                    procs::OWNED_EXCEL.lock().unwrap().insert(pid);
                    logsetup::info(LOG, format!("ツールが使う Excel: pid={pid}（終わったら必ず閉じる）"));
                }
            } else if line.starts_with("connect wait") {
                report(Some(0.05), &format!("SymNavi のログインを待っています（{} 秒）", k.get("sec").cloned().unwrap_or_else(|| "?".into())));
            } else if line.starts_with("connect ok") {
                report(Some(0.12), "SymNavi に接続しました");
            } else if line.starts_with("cmd open ok") {
                report(Some(0.18), &format!("RNE を開きました: {rne_name}"));
                keep_minimized(proc.as_ref());
            } else if line.starts_with("cmd save") {
                report(Some(0.22), "SymNavi が問い合わせを実行しています（結果を待っています）");
            } else if line.starts_with("wait ") {
                let (sec, limit) = (int(k.get("sec")), int(k.get("limit")).max(1));
                report(Some(0.22 + 0.30 * (sec as f64 / limit as f64).min(1.0)), &wait_text(sec, limit, &d, WAITING));
            } else if line.starts_with("found workbook") {
                report(Some(0.55), "SymNavi の結果を Excel から受け取りました");
            } else if line.starts_with("output ok") {
                report(Some(0.58), "SymNavi の結果を受け取りました");
            } else {
                report(None, line); // % は変えず文言だけ
            }
            Ok(())
        };
        report(Some(0.05), "SymNavi に接続しています（ログイン待ち）");
        let args: Vec<String> = vec![self.cfg.dde_app.clone(), self.cfg.dde_topic.clone(), rne.to_string_lossy().to_string(), xls.to_string_lossy().to_string(),
                                     startup.to_string(), timeout.to_string(), self.cfg.sheet_name.clone()];
        match self.runner.run("symnavi_dde.vbs", procs::SYMNAVI_DDE_VBS, &args, &mut on_line) {
            Ok(_) => Ok(()),
            Err(e) if e.message.contains("rc=6") => Err(ExtractError::new(format!(
                "SymNavi の結果が {timeout} 秒たっても届きませんでした（{rne_name}）。保存先ファイルも、Excel のブックもできていません。\
                 SymNavi の画面（タスクバー）に確認やエラーが出ていないか見てください。\
                 時間のかかる RNE なら、設定 → 参照先 → 詳細 の「保存完了待ち秒数」を増やしてください。"), "SYM-004")),
            Err(e) if e.message.contains("rc=4") => Err(ExtractError::new(format!(
                "SymNavi に接続できませんでした（{startup} 秒）。SymNavi.exe の場所、ログイン ID / パスワード、サーバー名を確認してください。"), "SYM-002")),
            Err(e) if e.message.contains("rc=5") => Err(ExtractError::new(format!("SymNavi が RNE を開けませんでした: {}。{}", rne.display(), tail_chars(&e.message, 200)), "SYM-003")),
            Err(e) => Err(e),
        }
    }

    fn mark(&mut self, label: &str) {
        self.marks.push((label.to_string(), Instant::now()));
    }

    fn log_marks(&self, tag: &str) {
        let m = &self.marks;
        if m.is_empty() {
            return;
        }
        let parts: Vec<String> = m.windows(2).map(|w| format!("{} {:.1} 秒", w[1].0, (w[1].1 - w[0].1).as_secs_f64())).collect();
        logsetup::info(LOG, format!("抽出の内訳 {tag}: {} / 合計 {:.1} 秒", parts.join(" / "), (m[m.len() - 1].1 - m[0].1).as_secs_f64()));
    }

    /// Windows の DDE（DDEML）を直接使う。Excel は使わない。命令ごとに処理されたかが分かる。
    /// 会話はその SymNavi と続けて使う（2 本目からは接続を省き、終わっても会話は切らない）
    #[allow(clippy::too_many_arguments)]
    fn dde_direct(&mut self, rne: &Path, xls: &Path, report: &Report, dialog: &Shared<Dialog>, fmt: &str) -> R<()> {
        let l = |line: &str| logsetup::info(LOG, format!("  [dde] {line}"));
        let (proc, watcher) = {
            let s = self.sess.as_ref().unwrap();
            (s.proc.clone(), s.watcher.clone())
        };
        let dead = { let p = proc.clone(); move || p.as_ref().map(|p| p.poll().is_some()).unwrap_or(false) };
        // 続けて使う会話があれば、その SymNavi とはもう接続済み
        let kept = self.sess.as_mut().unwrap().api.take();
        let is_reused = kept.is_some();
        let mut api = match kept {
            Some(a) => a,
            None => {
                let made = match &self.dde_factory {
                    Some(f) => f(),
                    None => new_dde(),
                };
                made.map_err(|e| ExtractError::new(e.0, "ENV-002"))?
            }
        };
        let limit = self.cfg.dde_timeout_sec;
        let open_wait = if is_reused { self.cfg.startup_wait_sec.min(REUSE_OPEN_WAIT_SEC) } else { self.cfg.startup_wait_sec };
        let mut connected = is_reused;
        let res = (|| -> R<()> {
            // --- 接続（SymNavi の起動・ログインを待つ）。続けて使う時は済んでいる ---
            let t0 = Instant::now();
            while !connected && !api.connect(&self.cfg.dde_app, &self.cfg.dde_topic) {
                let sec = t0.elapsed().as_secs_f64();
                if sec > self.cfg.startup_wait_sec as f64 || dead() {
                    l(&format!("connect failed sec={} error={}{}", sec as i64, dde::err_name(api.last_error()),
                               if dead() { format!(" symnavi_exited rc={}", proc.as_ref().map(|p| p.returncode()).unwrap_or_default()) } else { String::new() }));
                    return Err(ExtractError::new(format!("SymNavi に接続できませんでした（{} 秒）。SymNavi.exe の場所、ログイン ID / パスワード、サーバー名を確認してください。", sec as i64), "SYM-002"));
                }
                l(&format!("connect wait sec={} error={}", sec as i64, dde::err_name(api.last_error())));
                report(Some(0.05), &format!("SymNavi のログインを待っています（{} 秒）", sec as i64));
                api.pump(1.0);
            }
            if is_reused {
                l(&format!("connect reuse n={}", self.sess.as_ref().unwrap().uses - 1)); // この SymNavi で何本目か
                report(Some(0.12), "起動済みの SymNavi に続けて頼みます");
            } else {
                connected = true;
                l(&format!("connect ok sec={}", t0.elapsed().as_secs_f64() as i64));
                report(Some(0.12), "SymNavi に接続しました");
                self.mark("接続・ログイン");
            }

            // --- RNE を開く ---
            let startup = self.cfg.startup_wait_sec;
            let w2 = watcher.clone();
            let d2 = dialog.clone();
            let r2 = report.clone();
            let mut open_retry = move |_tries: u32, waited: f64, why: &str| {
                if why == "NOTPROCESSED" {
                    if let Some(w) = &w2 {
                        w.poll();
                        w.dismiss_start_screen();
                    }
                }
                let dt = d2.lock().unwrap().text.clone();
                r2(Some(0.12 + 0.05 * (waited / startup.max(1) as f64).min(1.0)),
                   &format!("SymNavi の準備ができるのを待っています（開く命令を送り直し中 {} 秒 / {open_wait} 秒）{}", waited as i64, if dt.is_empty() { String::new() } else { format!("。{dt}") }));
            };
            let (ok, _res, err) = dde::execute_with_retry(api.as_mut(), &format!("[Open(\"{}\")]", rne.display()), 60_000, open_wait as f64, &l, "open", Some(&dead), Some(&mut open_retry));
            if !ok {
                return Err(ExtractError::new(format!(
                    "SymNavi が RNE を開く命令を {open_wait} 秒送り直しても処理しませんでした（{}）: {}。SymNavi の画面（タスクバーの「Navigator クライアント」）に何が出ているか見てください。ログインに時間がかかるなら、設定 → 参照先 → 詳細 の「起動待ち秒数」を増やしてください。",
                    dde::err_name(err), rne.display()), "SYM-003"));
            }
            report(Some(0.18), &format!("RNE を開きました: {}", name_of(rne)));
            self.mark("開く");
            let watch = if self.windows() { watcher.as_deref() } else { None };
            keep_minimized(proc.as_ref());
            wait_busy_window(watch, limit, report, &dead, &l);
            keep_minimized(proc.as_ref());
            self.mark("問い合わせ（処理中）");

            // --- 保存。1 回だけ。失敗したら Excel 経由＝旧 VBA と同じ方式に切り替える（小窓を何度も出させない） ---
            let attempts = vec![(xls.to_path_buf(), fmt.to_string())];
            let mut failures: Vec<String> = vec![];
            for (i, (path, f)) in attempts.iter().enumerate() {
                dialog.lock().unwrap().error.clear();
                let _ = std::fs::remove_file(path);
                l(&format!("save try={}/{} format={f} path={}", i + 1, attempts.len(), path.display()));
                if self.save_once(api.as_mut(), path, f, limit, report, dialog, &dead, &l)? {
                    self.saved = Some((path.clone(), f.clone()));
                    if i > 0 {
                        logsetup::warning(LOG, format!("SymNavi は {}（{f}）になら保存できました。うまくいかなかった保存先: {}", path.display(), failures.join(" / ")));
                    }
                    return Ok(());
                }
                let e = dialog.lock().unwrap().error.clone();
                failures.push(format!("{}（{f}）: {}", path.display(), if e.is_empty() { "保存されなかった".to_string() } else { e }));
            }
            let hint = "SymNavi に結果を保存させるフォルダ（設定 → 参照先 → 詳細）が SymNavi から書けるか確かめてください。%LOCALAPPDATA% の中は、Microsoft Store 版の Python では SymNavi から見えません。";
            Err(ExtractError::new(format!("SymNavi が結果を保存できませんでした。{hint} 試した保存先: {}", failures.join(" / ")), "SYM-006"))
        })();
        // [Close()] は開いた RNE（文書）を閉じる命令。SymNavi 本体は閉じない（旧 VBA も別に閉じていた）
        if connected {
            let (ok, _r, err) = api.execute("[Close()]", 10_000);
            l(&format!("cmd close {}", if ok { "ok".to_string() } else { format!("error={}", dde::err_name(err)) }));
        }
        if connected {
            // 続けて使う会話として持っておく（接続できなかった時は切る）
            self.sess.as_mut().unwrap().api = Some(api);
        } else {
            api.close();
        }
        res
    }

    /// [Save] を送り、ファイルができて大きさが落ち着いたら true。SymNavi がエラーの小窓を出したら false
    #[allow(clippy::too_many_arguments)]
    fn save_once(&mut self, api: &mut dyn Dde, path: &Path, fmt: &str, limit: i64, report: &Report, dialog: &Shared<Dialog>,
                 dead: &dyn Fn() -> bool, l: &dyn Fn(&str)) -> R<bool> {
        let ts = Instant::now();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tick = {
            let (stop, report, dialog) = (stop.clone(), report.clone(), dialog.clone());
            std::thread::Builder::new().name("dde-tick".into()).spawn(move || {
                let mut next = 1.0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    if ts.elapsed().as_secs_f64() >= next {
                        next += 1.0;
                        let sec = ts.elapsed().as_secs_f64() as i64;
                        let d = dialog.lock().unwrap().clone();
                        report(Some(0.22 + 0.30 * (sec as f64 / limit.max(1) as f64).min(1.0)), &wait_text(sec, limit, &d, "SymNavi が結果を保存しています"));
                    }
                }
            }).ok()
        };
        // 小窓（エラー）が出たら送り直さない。断られても同じ小窓が積み上がるだけなので
        let d2 = dialog.clone();
        let cancel = move || dead() || !d2.lock().unwrap().error.is_empty();
        let (ok, _res, err) = dde::execute_with_retry(api, &format!("[Save(\"{}\", \"{fmt}\")]", path.display()), SAVE_ACK_SEC * 1000,
                                                      self.cfg.startup_wait_sec as f64, l, "save", Some(&cancel), None);
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = tick {
            let _ = t.join();
        }
        self.mark("保存の指示");
        // 小窓は少し遅れて出ることがあるので、ファイルを待つ間も見る
        let (mut last, mut since, mut last_echo, mut last_sec): (i64, Instant, i64, i64) = (-1, Instant::now(), -5, -1);
        let need = if ok { FILE_POLL_SEC } else { STABLE_SEC };
        loop {
            let d = dialog.lock().unwrap().clone();
            if !d.error.is_empty() {
                l(&format!("save failed by dialog: {}", head_chars(&d.error, 120)));
                return Ok(false);
            }
            let size = std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(-1);
            let now = Instant::now();
            if size != last {
                last = size;
                since = now;
            }
            // 大きさが落ち着いていて、SymNavi がファイルを閉じている（Windows では書き込み中は開けない）
            if size > 0 && (now - since).as_secs_f64() >= need && procs::file_released(path) {
                l(&format!("output ok via=file sec={:.1}: {} ({size} bytes)", (now - ts).as_secs_f64(), path.display()));
                self.mark("保存の確認");
                return Ok(true);
            }
            let sec = (now - ts).as_secs_f64() as i64;
            if !ok && err != dde::EXECACKTIMEOUT && sec >= NOT_ACCEPTED_GRACE_SEC && size < 0 {
                // 命令自体が断られ、ファイルも小窓も無い
                l(&format!("save not accepted error={}", dde::err_name(err)));
                let mut dd = dialog.lock().unwrap();
                if dd.error.is_empty() {
                    dd.error = format!("保存の命令が処理されませんでした（{}）", dde::err_name(err));
                }
                return Ok(false);
            }
            if sec - last_echo >= 5 {
                l(&format!("wait sec={sec} limit={limit} file={size}"));
                last_echo = sec;
            }
            if sec != last_sec {
                report(Some(0.22 + 0.30 * (sec as f64 / limit.max(1) as f64).min(1.0)), &wait_text(sec, limit, &d, WAITING));
                last_sec = sec;
            }
            if sec > limit || dead() {
                l(&format!("output missing after {sec}s: {}", path.display()));
                if dead() {
                    return Err(ExtractError::new("SymNavi が終了しました（中断された可能性）", "SYM-099"));
                }
                return Err(ExtractError::new(format!(
                    "SymNavi の結果が {limit} 秒たっても届きませんでした。保存先ファイルができていません。SymNavi の画面（タスクバー）に確認やエラーが出ていないか見てください。時間のかかる RNE なら、設定 → 参照先 → 詳細 の「保存完了待ち秒数」を増やしてください。"), "SYM-004"));
            }
            api.pump(FILE_POLL_SEC);
        }
    }

    /// 予備: ACE（cscript + xls_to_tsv.vbs）で xls を読む
    fn xls_by_ace(&self, out: &Path, tsv: &Path, report: &Report) -> R<()> {
        let args = vec![out.to_string_lossy().to_string(), self.cfg.sheet_name.clone(), tsv.to_string_lossy().to_string()];
        self.runner.run("xls_to_tsv.vbs", procs::XLS_TO_TSV_VBS, &args, &mut |line: &str| {
            if let Some(n) = line.strip_prefix("progress rows=").and_then(|v| v.trim().parse::<i64>().ok()) {
                report(Some((0.6 + 0.35 * (n as f64 / 20000.0).min(1.0)).min(0.95)), &format!("xls を読み込み中 {} 行", tsv::comma(n)));
            }
            Ok(())
        }).map(|_| ())
    }

    /// 受け取り方「拡張 API」: SymNavi の画面を起動する前に、全 RNE を拡張 API で実行する。
    /// 取り出せなかった RNE は今の方式（画面）で取り出す
    pub fn before_run(&mut self, items: &[(String, PathBuf)], work: &Path) {
        if self.cfg.receive != "api" {
            return;
        }
        let stamp = Local::now().format("%Y%m%dT%H%M%S").to_string();
        let jobs: Vec<J> = items.iter().filter(|(_, p)| p.exists())
            .map(|(tag, p)| json!({"tag": tag, "rne": p.to_string_lossy(), "out": work.join(format!("{tag}_api_{stamp}.txt")).to_string_lossy()})).collect();
        if jobs.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(work);
        let probe = if self.offline { Err(tsv::NaviApiError("拡張 API は Windows でのみ使えます".into())) } else {
            naviapi::run_probe(&self.cfg.exe, &self.cfg.server, &self.cred, &jobs, work, API_TIMEOUT_SEC)
        };
        let res = match probe {
            Ok(r) => r,
            Err(e) => {
                // 失敗しても実行は止めない
                logsetup::warning(LOG, format!("拡張 API で取り出せませんでした（今の方式で続けます）: {}", e.0));
                for j in &jobs {
                    self.api_failed.insert(logsetup::py_str(&j["tag"]), e.0.clone());
                }
                return;
            }
        };
        let s = |v: Option<&J>| v.filter(|x| !x.is_null()).map(logsetup::py_str).unwrap_or_else(|| "None".into());
        let steps = res.get("steps").and_then(|x| x.as_array()).cloned().unwrap_or_default();
        let login = steps.iter().find(|x| x.get("name") == Some(&json!("login"))).cloned().unwrap_or(json!({}));
        let err = res.get("error").filter(|e| !e.is_null() && *e != &json!("")).map(logsetup::py_str);
        let login_err = login.get("err").filter(|e| !e.is_null() && *e != &json!("")).map(logsetup::py_str).unwrap_or_default();
        let connect = res.get("connect").filter(|e| !e.is_null() && *e != &json!("")).map(logsetup::py_str).unwrap_or_else(|| "-".into());
        let ptr = res.get("ptr_size").and_then(|v| v.as_i64()).unwrap_or(0) * 8;
        let msg = format!("拡張 API の取り出し: 全体 {} 秒、ログイン {} 秒（rc={} {login_err}）、データベース接続 {connect}、PowerShell {}・{ptr} bit・{}{}",
                          s(res.get("seconds")), s(login.get("sec")), s(login.get("rc")), s(res.get("ps_version")), s(res.get("language_mode")),
                          err.as_ref().map(|e| format!("、エラー: {e}")).unwrap_or_default());
        if err.is_some() { logsetup::warning(LOG, msg) } else { logsetup::info(LOG, msg) }
        for j in &jobs {
            let tag = logsetup::py_str(&j["tag"]);
            let out = logsetup::py_str(&j["out"]);
            let mut job = res.get("jobs").and_then(|x| x.get(&tag)).and_then(|x| x.as_object()).cloned().unwrap_or_default();
            if job.is_empty() {
                self.api_failed.insert(tag, "拡張 API の結果がありません".into());
                continue;
            }
            job.insert("out".into(), json!(out));
            let job = J::Object(job);
            // 拡張 API で取り出す: 列名を付け、数の書き方を xls と同じにした TSV にする。だめならこの RNE は今の方式で
            let tsv_path = work.join(format!("{tag}_{stamp}_api.tsv"));
            match tsv::build_tsv(&job, &tsv_path) {
                Ok((n_rows, n_cols)) => {
                    self.api_tsv.insert(tag.clone(), (tsv_path, n_rows, n_cols, job));
                }
                Err(e) => {
                    logsetup::warning(LOG, format!("{tag}: 拡張 API の結果を使えません（今の方式で取り出します）: {}", e.0));
                    self.api_failed.insert(tag.clone(), e.0);
                }
            }
            let _ = std::fs::remove_file(&out);
        }
    }

    /// 起動済みの SymNavi があればそれを、無ければ起動する
    fn session(&mut self, report: &Report) -> R<()> {
        if let Some(s) = &self.sess {
            if s.alive() {
                logsetup::info(LOG, format!("起動済みの SymNavi を続けて使います（{} 本目。起動・ログインを省略）", s.uses + 1));
                report(Some(0.1), "起動済みの SymNavi を続けて使います（起動・ログインを省略）");
                return Ok(());
            }
            logsetup::warning(LOG, format!("続けて使う予定の SymNavi が終了していました（rc={}）。起動し直します", s.proc.as_ref().map(|p| p.returncode()).unwrap_or_else(|| "?".into())));
            self.close_session();
        }
        let dialog: Shared<Dialog> = Arc::new(Mutex::new(Dialog::default()));
        let rep: Shared<Option<Report>> = Arc::new(Mutex::new(None));
        let (d2, r2) = (dialog.clone(), rep.clone());
        let watcher = Arc::new(WindowWatcher::new(&self.cfg.exe, Some(Box::new(move |w: &Win, ww: &WindowWatcher| on_dialog(w, ww, &d2, &r2))),
                                                  vec![self.cred.id.clone(), self.cred.pass.clone()]));
        self.sess = Some(Session { proc: None, watcher: Some(watcher.clone()), watch_thread: None, api: None, uses: 0, started: Instant::now(),
                                   dialog, report: rep, ready: false });
        report(Some(0.02), "SymNavi を起動しています");
        if self.windows() {
            watcher.poll(); // 起動前の Excel の画面も記録しておく（残った Excel・開いているブック）
        }
        if !self.offline {
            let started = self.start().map(Arc::new);
            let proc = match started {
                Ok(p) => p,
                Err(e) => {
                    self.close_session();
                    return Err(e);
                }
            };
            self.sess.as_mut().unwrap().proc = Some(proc.clone());
            self.wait_window(&proc, &watcher, report);
            if winwatch::available() {
                let w = watcher.clone();
                self.sess.as_mut().unwrap().watch_thread = std::thread::Builder::new().name("win-watch".into()).spawn(move || w.run_loop()).ok();
            }
        }
        self.sess.as_mut().unwrap().ready = true;
        self.mark("起動・画面待ち");
        Ok(())
    }

    /// 続けて使っていた SymNavi を閉じる（DDE の会話を切り、SymNavi を普通に閉じる）。何度呼んでもよい
    pub fn close_session(&mut self) {
        let Some(mut sess) = self.sess.take() else { return };
        if let Some(mut api) = sess.api.take() {
            api.close();
        }
        if let Some(w) = &sess.watcher {
            w.stop();
            if let Some(t) = sess.watch_thread.take() {
                let t0 = Instant::now();
                while !t.is_finished() && t0.elapsed().as_secs_f64() < 3.0 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                if t.is_finished() {
                    let _ = t.join();
                }
            }
            w.final_poll(); // 最後の状態を残す
        }
        Self::stop(sess.proc.as_ref());
        if sess.uses > 1 {
            logsetup::info(LOG, format!("SymNavi を閉じました（{} 本を 1 回の起動で処理、{:.0} 秒）", sess.uses, sess.started.elapsed().as_secs_f64()));
        }
    }

    pub fn extract(&mut self, rne: &Path, tag: &str, work: &Path, report: &Report) -> R<PathBuf> {
        if !rne.exists() {
            return Err(ExtractError::new(format!("RNE ファイルがありません: {}", rne.display()), "RNE-001"));
        }
        if let Some((tsv_path, n_rows, n_cols, job)) = self.api_tsv.remove(tag) {
            let sec = job.get("sec").and_then(|s| s.as_object()).cloned().unwrap_or_default();
            let parts: Vec<String> = sec.iter().filter(|(k, _)| *k != "total").map(|(k, v)| format!("{k} {} 秒", logsetup::py_str(v))).collect();
            logsetup::info(LOG, format!("抽出の内訳 {tag}: 拡張 API（画面なし） {} / 合計 {} 秒（{n_rows} 行 × {n_cols} 列）", parts.join(" / "),
                                        sec.get("total").map(logsetup::py_str).unwrap_or_else(|| "None".into())));
            report(Some(1.0), &format!("拡張 API で取り出しました（{} 行 × {n_cols} 列）", tsv::comma(n_rows as i64)));
            return Ok(tsv_path);
        }
        if let Some(why) = self.api_failed.remove(tag) {
            logsetup::warning(LOG, format!("{tag}: 拡張 API で取り出せなかったため、SymNavi の画面で取り出します（{why}）"));
        }
        let stamp = format!("{}_{}", Local::now().format("%Y%m%dT%H%M%S"), std::process::id());
        std::fs::create_dir_all(work).map_err(|e| ExtractError::os(e.to_string()))?;
        // SymNavi に保存させるフォルダは %LOCALAPPDATA% の外（既定は <データの場所>\work）
        let save_dir = if !self.cfg.save_dir.is_empty() && !self.cfg.save_dir.contains('{') { PathBuf::from(&self.cfg.save_dir) } else { work.to_path_buf() };
        std::fs::create_dir_all(&save_dir).map_err(|e| ExtractError::os(e.to_string()))?;
        let tsv_path = save_dir.join(format!("{tag}_{stamp}.tsv"));
        let mut reuse = self.cfg.reuse_session && !self.reuse_broken;
        self.marks = vec![("開始".into(), Instant::now())];
        for attempt in 1..=2 {
            self.session(report)?;
            let reused = self.sess.as_ref().unwrap().uses > 0;
            self.sess.as_mut().unwrap().uses += 1;
            let mut keep;
            let res = self.extract_once(rne, tag, &save_dir, &tsv_path, report);
            let mut retry = false;
            match &res {
                Ok(_) => keep = true,
                Err(e) => {
                    let alive = self.sess.as_ref().map(|s| s.alive()).unwrap_or(false);
                    keep = KEEP_SESSION_CODES.contains(&e.code.as_str()) && alive;
                    if reused && attempt == 1 && (e.code == "SYM-002" || e.code == "SYM-003") && alive {
                        // 続けて使った SymNavi が命令を受け付けない（前の RNE の小窓が残っている等）。起動し直してこの RNE をやり直す
                        logsetup::warning(LOG, format!("続けて使った SymNavi が命令を受け付けませんでした。SymNavi を起動し直してやり直します（この実行の残りの RNE は 1 本ごとに起動します）: {}", e.message));
                        report(Some(0.02), "SymNavi が応答しないため、起動し直してやり直しています");
                        self.reuse_broken = true;
                        reuse = false;
                        keep = false;
                        retry = true;
                    }
                }
            }
            if let Some(s) = &self.sess {
                *s.dialog.lock().unwrap() = Dialog::default();
                *s.report.lock().unwrap() = None;
            }
            if !keep || !reuse {
                self.close_session();
            }
            if retry {
                continue;
            }
            return res;
        }
        unreachable!()
    }

    /// 起動済みの SymNavi で 1 本分: 開く → 保存 → 閉じる（文書だけ）→ 読む
    fn extract_once(&mut self, rne: &Path, tag: &str, save_dir: &Path, tsv_path: &Path, report: &Report) -> R<PathBuf> {
        // 保存形式。Excel 経由は旧 VBA と同じ BIFF。直接は設定（既定 BIFF）
        let use_excel = self.cfg.dde_client == "excel" || self.use_excel;
        let mut fmt = if use_excel { "BIFF".to_string() } else { if self.cfg.save_format.is_empty() { "TXT".into() } else { self.cfg.save_format.to_uppercase() } };
        let ext = match fmt.as_str() { "TXT" => ".txt", "CSV" => ".csv", "BIFF" => ".xls", _ => ".txt" };
        let short: String = tag.chars().take(8).collect();
        let mut out = save_dir.join(format!("{short}{ext}"));
        let _ = std::fs::remove_file(&out);
        self.saved = None;
        self.saved_enc = None;
        let (dialog, rep) = { let s = self.sess.as_ref().unwrap(); (s.dialog.clone(), s.report.clone()) };
        *dialog.lock().unwrap() = Dialog::default();
        *rep.lock().unwrap() = Some(report.clone());
        let mut excel: u32 = 0;
        let mut ok = false;
        let res = (|| -> R<PathBuf> {
            if use_excel {
                self.dde_via_excel(rne, &out, report, &dialog, &mut excel)?;
            } else {
                self.saved = None;
                if let Err(e) = self.dde_direct(rne, &out, report, &dialog, &fmt) {
                    if e.code != "SYM-006" || !self.cfg.excel_fallback {
                        return Err(e);
                    }
                    // 直接では SymNavi が保存できなかった。旧 VBA と同じ方式（Excel 経由・Excel 97-2003）でやり直す。
                    // 以降の RNE も、この実行の間は最初から Excel 経由にする（小窓を何度も出させない）
                    logsetup::warning(LOG, format!("直接の方式では SymNavi が保存できなかったため、旧 VBA と同じ Excel 経由に切り替えます: {}", e.message));
                    report(Some(0.2), "旧 VBA と同じ方式（Excel 経由）でやり直しています");
                    self.use_excel = true;
                    if let Some(mut a) = self.sess.as_mut().unwrap().api.take() {
                        a.close(); // 直接の会話は以後使わない
                    }
                    fmt = "BIFF".into();
                    out = save_dir.join(format!("{short}.xls"));
                    let _ = std::fs::remove_file(&out);
                    *dialog.lock().unwrap() = Dialog::default();
                    self.dde_via_excel(rne, &out, report, &dialog, &mut excel)?;
                }
                if let Some((p, f)) = self.saved.clone() {
                    out = p;
                    fmt = f;
                }
            }
            if use_excel {
                self.mark("SymNavi（Excel 経由）");
            }
            let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
            if size == 0 {
                return Err(ExtractError::new(format!("SymNavi の保存結果がありません: {}", out.display()), "SYM-004"));
            }
            logsetup::info(LOG, format!("SymNavi の保存結果: {} ({size} bytes, 形式 {fmt})", out.display()));
            // 指定した形式ではなく、ファイルの中身で読み方を決める（SymNavi は TXT を指定しても xls で保存することがある）
            if crate::io::xls::is_xls(&out) {
                report(Some(0.7), &format!("SymNavi の結果（Excel 97-2003）を読み込んでいます ({} bytes)", tsv::comma(size as i64)));
                let first = tsv::xls_to_tsv(&out, tsv_path, &self.cfg.sheet_name);
                let got = match first {
                    Ok(g) => Ok(g),
                    Err(e1) => {
                        // 書き終わりの直前に読んだ可能性。1 秒おいて 1 度だけ読み直す
                        logsetup::warning(LOG, format!("xls を読めませんでした。1 秒おいて読み直します: {}", e1.0));
                        dde::sleep(1.0);
                        tsv::xls_to_tsv(&out, tsv_path, &self.cfg.sheet_name)
                    }
                };
                match got {
                    Ok((n_rows, n_cols, sheet)) => {
                        logsetup::info(LOG, format!("xls（シート {sheet}）から TSV へ: {n_rows} 行 × {n_cols} 列（Rust で読込。ACE は使わない）"));
                        if sheet != self.cfg.sheet_name {
                            logsetup::warning(LOG, format!("シート「{}」が無いため、シート「{sheet}」を読みました", self.cfg.sheet_name));
                        }
                    }
                    Err(e) => {
                        if !cfg!(windows) {
                            return Err(ExtractError::new(format!("SymNavi の結果（xls）を読めません: {}", e.0), "XLS-001"));
                        }
                        logsetup::warning(LOG, format!("xls を読めないため、ACE（xls_to_tsv.vbs）で読みます: {}", e.0));
                        self.xls_by_ace(&out, tsv_path, report)?;
                    }
                }
            } else {
                report(Some(0.7), &format!("SymNavi の結果（テキスト）を読み込んでいます ({} bytes)", tsv::comma(size as i64)));
                let enc = self.saved_enc.clone().unwrap_or_else(|| "cp932".into());
                let (n_rows, n_cols) = tsv::text_to_tsv(&out, tsv_path, if fmt == "CSV" { "CSV" } else { "TXT" }, &enc)?;
                logsetup::info(LOG, format!("テキストから TSV へ: {n_rows} 行 × {n_cols} 列"));
            }
            self.mark("読込（TSV へ）");
            self.log_marks(tag);
            report(Some(1.0), "抽出完了");
            if !tsv_path.exists() {
                return Err(ExtractError::new(format!("TSV が作られませんでした: {}", tsv_path.display()), if fmt == "BIFF" { "XLS-001" } else { "TSV-001" }));
            }
            ok = true;
            Ok(tsv_path.to_path_buf())
        })();
        Self::close_excel(excel);
        if ok && out.exists() {
            let _ = std::fs::remove_file(&out);
        } else if out.exists() {
            logsetup::warning(LOG, format!("失敗したため SymNavi の保存結果を残します（調査用）: {}", out.display()));
        }
        res
    }
}

/// SymNavi の画面を最小化に戻す。SymNavi（MFC）は 2 本目以降の RNE を開くたびに画面を元の大きさに戻して前に出す
fn keep_minimized(proc: Option<&Arc<Proc>>) {
    let pid = proc.map(|p| p.pid).unwrap_or(0);
    if winwatch::available() && pid != 0 && winwatch::minimize_main(pid) > 0 {
        logsetup::info(LOG, "SymNavi の画面が前に出たため、最小化に戻しました");
    }
}

/// SymNavi が「処理中」の小窓（問い合わせ・読み込み中）を出している間は保存を頼まない
fn wait_busy_window(watcher: Option<&WindowWatcher>, limit: i64, report: &Report, dead: &dyn Fn() -> bool, l: &dyn Fn(&str)) {
    let Some(w) = watcher else { return };
    if !winwatch::available() {
        return;
    }
    let t0 = Instant::now();
    let mut seen = false;
    while t0.elapsed().as_secs_f64() < limit as f64 && !dead() {
        let busy = w.poll().into_iter().any(|x| w.is_symnavi(&x) && BUSY_TITLES.contains(&x.title.as_str()));
        if !busy {
            break;
        }
        seen = true;
        report(Some(0.2), &format!("SymNavi が問い合わせを実行しています（{} 秒）", t0.elapsed().as_secs_f64() as i64));
        dde::sleep(0.25);
    }
    if seen {
        l(&format!("busy window closed sec={:.1}", t0.elapsed().as_secs_f64()));
    }
    dde::sleep(0.3); // 終わった直後は少し待つ（断られても保存の命令は送り直す）
}

fn new_dde() -> std::result::Result<Box<dyn Dde>, dde::DdeError> {
    #[cfg(windows)]
    {
        dde::Win32Dde::new().map(|d| Box::new(d) as Box<dyn Dde>)
    }
    #[cfg(not(windows))]
    {
        Err(dde::DdeError("DDE は Windows でのみ使えます".into(), 0))
    }
}

// ---------------------------------------------------------------- データ更新から呼ぶ口
pub struct ExtractOptions {
    pub rne: PathBuf,
    pub work: PathBuf,
    pub exe: String,
    pub server: String,
    pub cred: Cred,
    pub startup_wait_sec: i64,
    pub result_wait_sec: i64,
    pub cscript_path: String,
}

/// SymNavi で RNE を実行し、(列, 行) を返す。行は列名 → 文字（Excel の Page1 と同じ値）
pub fn extract_rows(o: &ExtractOptions, report: Report) -> Result<(Vec<String>, Vec<Raw>)> {
    extract_rows_with(o, report, |_| {})
}

/// 試験用: 取り出す係を差し替えてから動かす
pub fn extract_rows_with(o: &ExtractOptions, report: Report, prepare: impl FnOnce(&mut SymNaviExtractor)) -> Result<(Vec<String>, Vec<Raw>)> {
    if o.cred.id.is_empty() || o.cred.pass.is_empty() {
        return Err(AppError::internal("RuntimeError", "SymNavi の ID・パスワードが登録されていません（パスの設定 → SymNavi のログイン）。"));
    }
    std::fs::create_dir_all(&o.work).map_err(|e| AppError::internal("OSError", e.to_string()))?;
    let cfg = Config {
        exe: o.exe.clone(), server: o.server.clone(), save_dir: o.work.to_string_lossy().to_string(), startup_wait_sec: o.startup_wait_sec,
        dde_timeout_sec: o.result_wait_sec, cscript_path: o.cscript_path.clone(), ..Default::default()
    };
    let mut ext = SymNaviExtractor::new(cfg, o.cred.clone(), &o.work);
    prepare(&mut ext);
    ext.runner.offline = ext.offline;
    let got = {
        report(Some(0.01), "SymNavi の準備をしています");
        // RNEConverter と同じく、準備の失敗では止めない（before_run は失敗を記録して続ける）
        ext.before_run(&[(TAG.to_string(), o.rne.clone())], &o.work);
        let r = ext.extract(&o.rne, TAG, &o.work, &report);
        ext.close_session();
        r
    };
    let tsv_path = got?;
    let t0 = Instant::now();
    let (columns, raw) = tsv::read_tsv(&tsv_path).map_err(|e| AppError::internal("TsvFormatError", e.0))?;
    logsetup::loaded("SymNavi の結果（倉入実績）", &tsv_path, Some(raw.len() as i64), t0.elapsed().as_secs_f64(), logsetup::fields(&[("columns", json!(columns.len()))]));
    let _ = std::fs::remove_file(&tsv_path);
    let rows: Vec<Raw> = raw.into_iter().map(|r| columns.iter().cloned().zip(r.into_iter().map(Value::Text)).collect()).collect();
    Ok((columns, rows))
}

/// 残っている子プロセスをすべて終了させる。戻り値は終了させた数
pub fn kill_children() -> usize {
    procs::kill_children()
}
