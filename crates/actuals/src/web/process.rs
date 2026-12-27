//! プロセスの確かめ・終わらせ方と、この PC で 1 つだけの印（web.lock）。Python 版 web/server.py の同名の処理を移したもの。
//!
//! Windows はプロセスの番号を使い回すので、番号だけでは「あの時のツール」か分からない。起動時刻も比べる。
use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDateTime, TimeZone};
use serde_json::{json, Map, Value as J};

use crate::app::logsetup;
use crate::app::pyjson;
use crate::app::settings::Paths;

const LOG: &str = "actuals.web";
pub const START_TOLERANCE_SEC: f64 = 2.0;

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    fn open(pid: u32) -> Option<HANDLE> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() { None } else { Some(h) }
    }

    pub fn alive(pid: u32) -> bool {
        let Some(h) = open(pid) else { return false };
        let mut code: u32 = 0;
        unsafe {
            GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
        }
        code == 259 // STILL_ACTIVE
    }

    pub fn started(pid: u32) -> Option<f64> {
        let h = open(pid)?;
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        let ok = unsafe { GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) };
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return None;
        }
        let ft = ((c.dwHighDateTime as u64) << 32) | c.dwLowDateTime as u64; // 1601-01-01 からの 100ns
        Some(ft as f64 / 1e7 - 11644473600.0)
    }
}

/// プロセスが動いているか（終わったが親が回収していないゾンビは動いていない扱い）
pub fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        win::alive(pid)
    }
    #[cfg(not(windows))]
    {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(s) => s.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().next()).map(|st| st != "Z").unwrap_or(true),
            Err(_) => false,
        }
    }
}

/// プロセスが起動した時刻（エポック秒）。分からなければ None
pub fn proc_started(pid: u32) -> Option<f64> {
    #[cfg(windows)]
    {
        win::started(pid)
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let ticks: f64 = s.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
        let st = std::fs::read_to_string("/proc/stat").ok()?;
        let btime: f64 = st.lines().find(|l| l.starts_with("btime"))?.split_whitespace().nth(1)?.parse().ok()?;
        Some(btime + ticks / 100.0) // SC_CLK_TCK（Linux は 100）
    }
}

pub const MODE_BROWSER: &str = "browser";
pub const MODE_DESKTOP: &str = "desktop";

pub fn mode_label(mode: &str) -> &'static str {
    if mode == MODE_DESKTOP { "デスクトップ版" } else { "ブラウザ版" }
}

/// web.lock・server.json に書く: どちらの版か・番号・書いた時刻・起動時刻
pub fn lock_record(mode: &str) -> Map<String, J> {
    let pid = std::process::id();
    let mut m = Map::new();
    m.insert("mode".into(), json!(mode));
    m.insert("pid".into(), json!(pid));
    m.insert("time".into(), json!(Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()));
    m.insert("started".into(), proc_started(pid).map(|x| json!(x)).unwrap_or(J::Null));
    if mode == MODE_DESKTOP {
        // 1 つの exe になったので、窓の番号はこのプロセスそのもの（stop.bat が窓に「閉じて」と頼む相手）
        m.insert("exe_pid".into(), json!(pid));
    }
    m
}

pub fn read_json(p: &Path) -> Map<String, J> {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<J>(&s).ok()).and_then(|j| j.as_object().cloned()).unwrap_or_default()
}

fn rec_pid(rec: &Map<String, J>) -> u32 {
    match rec.get("pid") {
        Some(J::Number(n)) => n.as_u64().unwrap_or(0) as u32,
        Some(J::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// 記録を書いたツールが、いまも動いているか。番号と起動時刻の両方が合う時だけ true。
/// 前の版の記録（起動時刻なし）は「書いた時刻より後に起動したプロセスは、書いた本人ではない」で見分ける。
pub fn is_ours(rec: &Map<String, J>) -> bool {
    let pid = rec_pid(rec);
    if pid == 0 || !pid_alive(pid) {
        return false;
    }
    let Some(st) = proc_started(pid) else { return true };
    match rec.get("started") {
        Some(J::Null) | None => {}
        Some(v) => {
            return match v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())) {
                Some(s) => (st - s).abs() <= START_TOLERANCE_SEC,
                None => false,
            }
        }
    }
    let written = rec.get("time").and_then(|t| t.as_str()).and_then(|t| NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S").ok())
        .and_then(|d| Local.from_local_datetime(&d).single()).map(|d| d.timestamp() as f64);
    match written {
        Some(w) => st <= w + START_TOLERANCE_SEC,
        None => true,
    }
}

/// もう一方の版（me でない方）が動いていれば、その記録
pub fn other_running(paths: &Paths, me: &str) -> Option<Map<String, J>> {
    let rec = read_json(&paths.runtime().join("web.lock"));
    let mode = rec.get("mode").and_then(|m| m.as_str()).unwrap_or(MODE_BROWSER).to_string();
    if !rec.is_empty() && mode != me && is_ours(&rec) { Some(rec) } else { None }
}

#[derive(Debug)]
pub struct LockHeld(pub String);

/// この PC で 1 つだけ（死んだプロセスのロックは回収）
pub struct LocalLock {
    pub path: PathBuf,
    pub mode: String,
    acquired: bool,
}

impl LocalLock {
    pub fn new(path: PathBuf, mode: &str) -> LocalLock {
        LocalLock { path, mode: mode.into(), acquired: false }
    }

    pub fn acquire(&mut self) -> Result<(), LockHeld> {
        if let Some(p) = self.path.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        for _ in 0..2 {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&self.path) {
                Ok(f) => {
                    use std::io::Write;
                    let mut f = f;
                    let _ = f.write_all(pyjson::dumps_plain(&J::Object(lock_record(&self.mode))).as_bytes());
                    self.acquired = true;
                    return Ok(());
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let rec = read_json(&self.path);
                    if is_ours(&rec) {
                        return Err(LockHeld(format!("pid={}", rec.get("pid").map(logsetup::py_str).unwrap_or_default())));
                    }
                    if !rec.is_empty() {
                        logsetup::warning(LOG, format!(
                            "残っていた web.lock を片付けます（書いたプロセスはもう動いていません。番号 {} は別のプログラムか、終わっています）: {}",
                            rec.get("pid").map(logsetup::py_str).unwrap_or_else(|| "None".into()), logsetup::py_str(&J::Object(rec.clone()))));
                    }
                    let _ = std::fs::remove_file(&self.path);
                }
                Err(_) => break,
            }
        }
        Err(LockHeld(self.path.to_string_lossy().to_string()))
    }

    pub fn release(&mut self) {
        if self.acquired {
            let _ = std::fs::remove_file(&self.path);
            self.acquired = false;
        }
    }
}

impl Drop for LocalLock {
    fn drop(&mut self) {
        self.release();
    }
}

/// 残った web.lock・server.json を片付ける
pub fn tidy(paths: &Paths, why: &str) {
    for f in ["web.lock", "server.json"] {
        let _ = std::fs::remove_file(paths.runtime().join(f));
    }
    logsetup::warning(LOG, format!("片付けました。Start.vbs で起動できます（{why}）"));
}

#[cfg(windows)]
fn no_window(c: &mut std::process::Command) -> &mut std::process::Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000)
}

#[cfg(not(windows))]
fn no_window(c: &mut std::process::Command) -> &mut std::process::Command {
    c
}

/// 応答しないプロセスを止める（Windows は taskkill /T /F で子プロセスごと）
pub fn kill(pid: u32) -> bool {
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        c
    } else {
        let mut c = std::process::Command::new("kill");
        c.args(["-TERM", &pid.to_string()]);
        c
    };
    no_window(&mut c).output().map(|o| o.status.success()).unwrap_or(false)
}

/// 窓に「閉じて」と頼む（Windows は taskkill の /F 無し = 窓を閉じる知らせ）
pub fn ask_close(pid: u32) -> bool {
    let mut c = if cfg!(windows) {
        let mut c = std::process::Command::new("taskkill");
        c.args(["/PID", &pid.to_string()]);
        c
    } else {
        let mut c = std::process::Command::new("kill");
        c.args(["-TERM", &pid.to_string()]);
        c
    };
    no_window(&mut c).output().map(|o| o.status.success()).unwrap_or(false)
}

/// 利用者に知らせる。出力先があれば書くだけ、無ければ（Start.vbs から窓なしで起動）窓で知らせる
pub fn notify(message: &str) {
    logsetup::error(LOG, message);
    if crate::control::launcher() {
        // ランチャー管理下: 窓は出さない（通知は error で済ませている）。標準出力は通知だけなので標準エラーへ
        crate::control::err_line(message);
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::GetConsoleWindow;
        let has_console = unsafe { !GetConsoleWindow().is_null() };
        if has_console {
            crate::control::out_line(message);
        } else if std::env::var_os("ACTUALS_NO_DIALOG").is_none() {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR};
            let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
            let (m, t) = (w(message), w("倉入実績集計"));
            unsafe { MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_ICONERROR) };
        }
    }
    #[cfg(not(windows))]
    crate::control::out_line(message);
}

/// 既定のブラウザで開く（Windows は ShellExecute。Python の webbrowser.open と同じ）
pub fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        let w = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (op, u) = (w("open"), w(url));
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), 1) };
        if (r as isize) <= 32 {
            logsetup::warning(LOG, format!("ブラウザを開けません: {}（{url} を手で開いてください）", r as isize));
        }
    }
    #[cfg(not(windows))]
    {
        if std::process::Command::new("xdg-open").arg(url).spawn().is_err() {
            logsetup::warning(LOG, format!("ブラウザを開けません（{url} を手で開いてください）"));
        }
    }
}
