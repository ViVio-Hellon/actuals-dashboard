//! SymNavi と Excel の画面（ウィンドウ）を見張る。Windows のみ。Python 版 actuals/symnavi/extract/winwatch.py を移したもの。
//!
//! 目的は 2 つ:
//! - 後追い: 実行中に SymNavi / Excel が出した画面（ログイン・確認・エラーの小窓など）の題名をログに残す。
//! - 待ち合わせ: SymNavi の画面が出る（起動・ログインが進む）まで、命令を送るのを待つ。
//!
//! 見るのは SymNavi.exe と同じフォルダの exe と EXCEL.EXE の画面だけ（他のアプリの画面は記録しない）。
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::app::logsetup;

const LOG: &str = "actuals.symnavi.extract.winwatch";
pub const DIALOG_CLASS: &str = "#32770"; // Windows 標準の小窓（確認・エラー・入力）

#[derive(Clone, Debug, Default)]
pub struct Win {
    pub hwnd: isize,
    pub title: String,
    pub class: String,
    pub pid: u32,
    pub exe: String,
    pub iconic: bool,
    pub hidden: bool,
    pub minbox: bool,
    pub labels: Vec<String>,
    pub buttons: Vec<String>,
    pub texts: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Child {
    pub hwnd: isize,
    pub class: String,
    pub text: String,
}

pub fn available() -> bool {
    cfg!(windows)
}

#[cfg(windows)]
mod win {
    use super::{Child, Win, DIALOG_CLASS};
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::{CloseHandle, BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, EnumWindows, GetClassNameW, GetWindow, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SendMessageTimeoutW, ShowWindow, GWL_STYLE, GW_OWNER,
        SMTO_ABORTIFHUNG, WM_GETTEXT,
    };

    fn class_of(h: HWND, cap: usize) -> String {
        let mut b = vec![0u16; cap];
        let n = unsafe { GetClassNameW(h, b.as_mut_ptr(), cap as i32) };
        String::from_utf16_lossy(&b[..n.max(0) as usize])
    }

    fn exe_of(pid: u32, cache: &mut HashMap<u32, String>) -> String {
        if let Some(e) = cache.get(&pid) {
            return e.clone();
        }
        let mut path = String::new();
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                let mut b = vec![0u16; 1024];
                let mut size: u32 = 1024;
                if QueryFullProcessImageNameW(h, 0, b.as_mut_ptr(), &mut size) != 0 {
                    path = String::from_utf16_lossy(&b[..size as usize]);
                }
                CloseHandle(h);
            }
        }
        cache.insert(pid, path.clone());
        path
    }

    struct Acc {
        out: Vec<Win>,
        cache: HashMap<u32, String>,
    }

    unsafe extern "system" fn top_cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let acc = &mut *(lp as *mut Acc);
        let mut hidden = false;
        if IsWindowVisible(hwnd) == 0 {
            // 持ち主の画面が最小化されているために隠れている小窓も含める（Windows は最小化すると小窓も隠す）
            if class_of(hwnd, 16) != DIALOG_CLASS {
                return 1;
            }
            let owner = GetWindow(hwnd, GW_OWNER);
            if owner.is_null() || IsIconic(owner) == 0 {
                return 1;
            }
            hidden = true;
        }
        let n = GetWindowTextLengthW(hwnd);
        let mut title = String::new();
        if n > 0 {
            let mut b = vec![0u16; n as usize + 1];
            let got = GetWindowTextW(hwnd, b.as_mut_ptr(), n + 1);
            title = String::from_utf16_lossy(&b[..got.max(0) as usize]);
        }
        let class = class_of(hwnd, 256);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let exe = exe_of(pid, &mut acc.cache);
        acc.out.push(Win {
            hwnd: hwnd as isize, title, class, pid, exe, iconic: IsIconic(hwnd) != 0, hidden,
            minbox: (GetWindowLongW(hwnd, GWL_STYLE) as u32 & 0x0002_0000) != 0, // WS_MINIMIZEBOX
            ..Default::default()
        });
        1
    }

    pub fn list_windows() -> Vec<Win> {
        let mut acc = Acc { out: vec![], cache: HashMap::new() };
        unsafe { EnumWindows(Some(top_cb), &mut acc as *mut Acc as LPARAM) };
        acc.out
    }

    pub fn pid_of_hwnd(hwnd: isize) -> u32 {
        let mut pid: u32 = 0;
        unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
        pid
    }

    fn text_of(h: HWND) -> Option<String> {
        let mut b = vec![0u16; 256];
        let mut res: usize = 0;
        let ok = unsafe { SendMessageTimeoutW(h, WM_GETTEXT, 256, b.as_mut_ptr() as LPARAM, SMTO_ABORTIFHUNG, 200, &mut res) };
        if ok == 0 {
            return None;
        }
        let end = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        Some(String::from_utf16_lossy(&b[..end]))
    }

    unsafe extern "system" fn child_cb(h: HWND, lp: LPARAM) -> BOOL {
        let found = &mut *(lp as *mut Vec<Child>);
        let cls = class_of(h, 64);
        if super::TEXT_CLASSES.contains(&cls.to_lowercase().as_str()) {
            if let Some(t) = text_of(h) {
                found.push(Child { hwnd: h as isize, class: cls, text: t.replace('&', "").split_whitespace().collect::<Vec<_>>().join(" ") });
            }
        }
        (found.len() < 40) as BOOL
    }

    pub fn children(hwnd: isize) -> Vec<Child> {
        let mut found: Vec<Child> = vec![];
        unsafe { EnumChildWindows(hwnd as HWND, Some(child_cb), &mut found as *mut Vec<Child> as LPARAM) };
        found
    }

    pub fn post(hwnd: isize, msg: u32) -> bool {
        unsafe { PostMessageW(hwnd as HWND, msg, 0, 0) != 0 }
    }

    pub fn show(hwnd: isize, cmd: i32) {
        unsafe { ShowWindow(hwnd as HWND, cmd) };
    }
}

/// 小窓の中身として読む部品（文字の表示とボタン）。入力欄（Edit）はパスワードがあり得るので読まない
pub const TEXT_CLASSES: [&str; 2] = ["static", "button"];

/// 見えているトップレベルウィンドウの一覧（題名・クラス・PID・exe・最小化）
pub fn list_windows() -> Vec<Win> {
    #[cfg(windows)]
    {
        win::list_windows()
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}

pub fn pid_of_hwnd(hwnd: isize) -> u32 {
    if !available() || hwnd == 0 {
        return 0;
    }
    #[cfg(windows)]
    {
        win::pid_of_hwnd(hwnd)
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// 小窓の部品（ラベル・ボタン）の hwnd・クラス・文字
pub fn children(hwnd: isize) -> Vec<Child> {
    if !available() || hwnd == 0 {
        return vec![];
    }
    #[cfg(windows)]
    {
        win::children(hwnd)
    }
    #[cfg(not(windows))]
    {
        vec![]
    }
}

fn post(_hwnd: isize, _msg: u32) -> bool {
    #[cfg(windows)]
    {
        win::post(_hwnd, _msg)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 小窓の中の、文字が label_prefix で始まるボタンを押す（BM_CLICK）。押したら true
pub fn click_button(dialog_hwnd: isize, label_prefix: &str) -> bool {
    if !available() {
        return false;
    }
    for c in children(dialog_hwnd) {
        if c.class.to_lowercase() == "button" && c.text.starts_with(label_prefix) {
            return post(c.hwnd, 0x00F5); // BM_CLICK
        }
    }
    false
}

/// その PID の本体の画面（最小化ボタンのある画面。小窓は除く）が出ていたら、前に出さずに最小化する。最小化した数を返す
pub fn minimize_main(pid: u32) -> usize {
    if !available() || pid == 0 {
        return 0;
    }
    let mut n = 0;
    for w in list_windows() {
        if w.pid == pid && w.class != DIALOG_CLASS && !w.hidden && !w.iconic && w.minbox {
            #[cfg(windows)]
            win::show(w.hwnd, 7); // SW_SHOWMINNOACTIVE（最小化。ほかの画面から前を奪わない）
            n += 1;
        }
    }
    n
}

/// その PID の見えているトップレベル画面に「閉じる」（WM_CLOSE）を送る。送った数を返す
pub fn post_close(pid: u32) -> usize {
    if !available() || pid == 0 {
        return 0;
    }
    list_windows().iter().filter(|w| w.pid == pid && post(w.hwnd, 0x0010)).count()
}

fn basename(p: &str) -> String {
    p.rsplit(['\\', '/']).next().unwrap_or("").to_string()
}

fn mask_text(mut text: String, mask: &[String]) -> String {
    for m in mask {
        if m.chars().count() >= 2 {
            text = text.replace(m.as_str(), "<伏せ字>");
        }
    }
    text
}

pub fn describe(w: &Win, mask: &[String]) -> String {
    let kind = if w.class == DIALOG_CLASS { "小窓" } else { "画面" };
    let state = if w.iconic { "、最小化" } else { "" };
    let exe = { let b = basename(&w.exe); if b.is_empty() { "?".to_string() } else { b } };
    let title = if w.title.is_empty() { "（題名なし）" } else { &w.title };
    let mut text = format!("{kind}「{title}」({exe} pid={} class={}{state})", w.pid, w.class);
    if !w.texts.is_empty() {
        text.push_str(&format!(" 中身: {}", w.texts.iter().map(|t| format!("「{t}」")).collect::<Vec<_>>().join(" / ")));
    }
    mask_text(text, mask)
}

/// Windows の os.path.normcase（小文字・区切りを \ に）
fn normcase(p: &str) -> String {
    if cfg!(windows) { p.replace('/', "\\").to_lowercase() } else { p.to_string() }
}

fn dirname(p: &str) -> String {
    match p.rfind(['\\', '/']) {
        Some(i) => p[..i].to_string(),
        None => String::new(),
    }
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

type OnDialog<'a> = Box<dyn Fn(&Win, &WindowWatcher<'a>) + Send + Sync + 'a>;

struct State {
    seen: HashMap<isize, String>,
    current: Vec<Win>,
    dismissed: HashSet<isize>,
}

/// SymNavi / Excel の画面の出入りをログに書く。小窓が出たら on_dialog で知らせる
pub struct WindowWatcher<'a> {
    pub mask: Vec<String>,
    sym_dir: String,
    pub interval: f64,
    on_dialog: Option<OnDialog<'a>>,
    stop: AtomicBool,
    pub symnavi_seen: AtomicBool,
    st: Mutex<State>,
    poll_lock: Mutex<()>,
}

/// SymNavi の「起動画面」（新規 / 開く / キャンセル と「次回の起動時にもこの画面を表示」）。
/// 出ている間は DDE の命令を NOTPROCESSED で断るので、キャンセル（メイン画面へ進む）を押す
pub const START_SCREEN_MARK: &str = "次回の起動時にもこの画面を表示";

impl<'a> WindowWatcher<'a> {
    pub fn new(symnavi_exe: &str, on_dialog: Option<OnDialog<'a>>, mask: Vec<String>) -> WindowWatcher<'a> {
        let sym_dir = if symnavi_exe.is_empty() { String::new() } else {
            let abs = std::path::absolute(Path::new(symnavi_exe)).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| symnavi_exe.to_string());
            normcase(&dirname(&abs))
        };
        WindowWatcher {
            mask: mask.into_iter().filter(|m| !m.is_empty()).collect(),
            sym_dir,
            interval: 1.0,
            on_dialog,
            stop: AtomicBool::new(false),
            symnavi_seen: AtomicBool::new(false),
            st: Mutex::new(State { seen: HashMap::new(), current: vec![], dismissed: HashSet::new() }),
            poll_lock: Mutex::new(()),
        }
    }

    pub fn current(&self) -> Vec<Win> {
        self.st.lock().unwrap().current.clone()
    }

    /// SymNavi の起動画面が出ていればキャンセルを押す。押したら true（同じ画面には 1 度だけ）
    pub fn dismiss_start_screen(&self) -> bool {
        for w in self.current() {
            let is_start = self.is_symnavi(&w) && w.class == DIALOG_CLASS && w.texts.iter().any(|t| t.contains(START_SCREEN_MARK));
            if is_start && self.st.lock().unwrap().dismissed.insert(w.hwnd) && click_button(w.hwnd, "キャンセル") {
                logsetup::warning(LOG, "SymNavi の起動画面が出ていたため「キャンセル」を押しました（命令を受け付けない原因のため）。SymNavi のオプション → 画面タブ →「起動画面 表示する」をオフにすると出なくなります");
                return true;
            }
        }
        false
    }

    pub fn is_symnavi(&self, w: &Win) -> bool {
        let exe = normcase(&w.exe);
        !self.sym_dir.is_empty() && !exe.is_empty() && dirname(&exe) == self.sym_dir
    }

    pub fn is_excel(w: &Win) -> bool {
        basename(&w.exe).to_lowercase() == "excel.exe"
    }

    pub fn snapshot(&self) -> Vec<Win> {
        let mut out: Vec<Win> = list_windows().into_iter().filter(|w| self.is_symnavi(w) || Self::is_excel(w)).collect();
        for w in out.iter_mut() {
            if w.class == DIALOG_CLASS {
                // 小窓が何を言っているか（ラベルとボタンを分けて持つ）
                let parts: Vec<Child> = children(w.hwnd).into_iter().filter(|c| !c.text.is_empty()).collect();
                w.labels = parts.iter().filter(|c| c.class.to_lowercase() != "button").map(|c| first_chars(&c.text, 200)).take(12).collect();
                w.buttons = parts.iter().filter(|c| c.class.to_lowercase() == "button").map(|c| first_chars(&c.text, 40)).take(8).collect();
                w.texts = w.labels.iter().chain(w.buttons.iter()).cloned().collect();
            }
        }
        out
    }

    /// 1 回見る。変化をログに書き、今の対象画面を返す（見張りの糸と処理側の両方から呼ばれる）
    pub fn poll(&self) -> Vec<Win> {
        let _g = self.poll_lock.lock().unwrap_or_else(|e| e.into_inner());
        let now = self.snapshot();
        let cur: Vec<(isize, String)> = now.iter().map(|w| (w.hwnd, describe(w, &self.mask))).collect();
        let mut new_dialogs: Vec<Win> = vec![];
        {
            let mut st = self.st.lock().unwrap();
            let mut seen_now: HashMap<isize, String> = HashMap::new();
            for (hwnd, text) in &cur {
                if st.seen.get(hwnd) != Some(text) {
                    let who = if now.iter().any(|w| w.hwnd == *hwnd && self.is_symnavi(w)) { "SymNavi" } else { "Excel" };
                    logsetup::info(LOG, format!("{who} の{}: {text}", if st.seen.contains_key(hwnd) { "画面が変わりました" } else { "画面が出ました" }));
                    let w = now.iter().find(|x| x.hwnd == *hwnd).unwrap();
                    if w.class == DIALOG_CLASS && self.on_dialog.is_some() {
                        new_dialogs.push(w.clone());
                    }
                }
                seen_now.insert(*hwnd, text.clone());
            }
            let gone: Vec<String> = st.seen.iter().filter(|(h, _)| !seen_now.contains_key(h)).map(|(_, t)| t.clone()).collect();
            for t in gone {
                logsetup::info(LOG, format!("画面が閉じました: {t}"));
            }
            st.seen = seen_now;
            st.current = now.clone();
        }
        if let Some(f) = &self.on_dialog {
            for w in &new_dialogs {
                f(w, self);
            }
        }
        if now.iter().any(|w| self.is_symnavi(w)) {
            self.symnavi_seen.store(true, Ordering::Relaxed);
        }
        now
    }

    /// SymNavi の画面が出るまで待つ。出たら true、timeout で false
    pub fn wait_symnavi(&self, timeout: f64, cancel: &dyn Fn() -> bool, tick: &dyn Fn(f64)) -> bool {
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f64() < timeout {
            if self.poll().iter().any(|w| self.is_symnavi(w)) {
                return true;
            }
            if cancel() {
                return false;
            }
            tick(t0.elapsed().as_secs_f64());
            std::thread::sleep(Duration::from_millis(500));
        }
        false
    }

    /// 見張りの糸（scope の中で回す。stop() で終わる）
    pub fn run_loop(&self) {
        if !available() {
            return;
        }
        loop {
            let t0 = Instant::now();
            while t0.elapsed().as_secs_f64() < self.interval {
                if self.stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if self.stop.load(Ordering::Relaxed) {
                return;
            }
            self.poll(); // 見張りの失敗で処理は止めない（poll は失敗を投げない）
        }
    }

    /// 見張りを止める（糸は scope が待つ）。最後の状態を残す
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    pub fn final_poll(&self) {
        self.poll();
    }
}
