//! 子プロセス（SymNavi・cscript・PowerShell）の起動・見張り・終了。Python 版 extract/symnavi.py の
//! _register / kill_children / _kill_pid / VbsRunner と、naviapi.run_probe の起動部分を移したもの。
//!
//! 実行中の子プロセスは必ず記録し、窓を閉じられた・中断されたときに終了させる。
//! symnavi_dde.vbs が作った（見えない）Excel の PID も記録する（cscript を止めても Excel は残るので、PID で終了させる）。
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
#[cfg(windows)]
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use once_cell::sync::Lazy;

use super::{winwatch, ExtractError};
use crate::app::logsetup;

const LOG: &str = "actuals.symnavi.extract.symnavi";

/// 実行中の子プロセス（pid → 種類）。kill_children が終わらせる
static CHILDREN: Lazy<Mutex<HashMap<u32, &'static str>>> = Lazy::new(|| Mutex::new(HashMap::new()));
/// ツールが作った Excel の PID
pub static OWNED_EXCEL: Lazy<Mutex<HashSet<u32>>> = Lazy::new(|| Mutex::new(HashSet::new()));

pub fn register(pid: u32, what: &'static str) {
    CHILDREN.lock().unwrap().insert(pid, what);
}

pub fn unregister(pid: u32) {
    CHILDREN.lock().unwrap().remove(&pid);
}

pub fn pid_alive(pid: u32) -> bool {
    crate::web::process::pid_alive(pid)
}

/// 番号のプロセスを強制終了する（TerminateProcess。Python の Popen.kill と同じ）
pub fn terminate(pid: u32) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = TerminateProcess(h, 1) != 0;
        CloseHandle(h);
        ok
    }
    #[cfg(not(windows))]
    {
        Command::new("kill").args(["-KILL", &pid.to_string()]).output().map(|o| o.status.success()).unwrap_or(false)
    }
}

/// 終わるまで待つ（秒）。終わったら true
pub fn wait_gone(pid: u32, seconds: f64) -> bool {
    let t0 = Instant::now();
    loop {
        if !pid_alive(pid) {
            return true;
        }
        if t0.elapsed().as_secs_f64() >= seconds {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(windows)]
pub fn no_window(c: &mut Command) -> &mut Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0800_0000) // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
pub fn no_window(c: &mut Command) -> &mut Command {
    c
}

/// PID のプロセスを終了させる（Windows のみ）。終了させたら true
pub fn kill_pid(pid: u32) -> bool {
    if !cfg!(windows) || pid == 0 || !pid_alive(pid) {
        return false;
    }
    let r = no_window(Command::new("taskkill").args(["/F", "/PID", &pid.to_string()])).output();
    let rc = r.as_ref().ok().and_then(|o| o.status.code()).unwrap_or(-1);
    logsetup::warning(LOG, format!("残っていたツールの Excel を終了させました (pid={pid} rc={rc})"));
    rc == 0
}

/// 残っている子プロセスをすべて終了させる。戻り値は終了させた数
pub fn kill_children() -> usize {
    let mut n = 0;
    let owned: Vec<u32> = OWNED_EXCEL.lock().unwrap().drain().collect();
    for pid in owned {
        if kill_pid(pid) {
            n += 1;
        }
    }
    let kids: Vec<u32> = CHILDREN.lock().unwrap().keys().copied().collect();
    for pid in kids {
        if pid_alive(pid) {
            // まず普通に閉じる（SymNavi はサーバからログオフできる）。応答が無ければ強制終了
            if winwatch::post_close(pid) > 0 && wait_gone(pid, 5.0) {
                n += 1;
                unregister(pid);
                continue;
            }
            terminate(pid);
            wait_gone(pid, 5.0);
            n += 1;
        }
        unregister(pid);
    }
    n
}

/// Windows の出力（cp932。だめなら UTF-8。どちらでもなければ cp932 で置き換え）
pub fn decode_out(b: &[u8]) -> String {
    if let Some(s) = encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(b) {
        return s.to_string();
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_string();
    }
    encoding_rs::SHIFT_JIS.decode_without_bom_handling(b).0.to_string()
}

// ---------------------------------------------------------------- SymNavi 本体
/// 起動した SymNavi（窓を持つプロセス）
pub struct Proc {
    pub pid: u32,
    #[cfg(windows)]
    handle: isize,
    #[cfg(not(windows))]
    child: Mutex<std::process::Child>,
    code: Mutex<Option<i64>>,
}

impl Proc {
    /// 終わっていれば終了コード
    pub fn poll(&self) -> Option<i64> {
        if let Some(c) = *self.code.lock().unwrap() {
            return Some(c);
        }
        #[cfg(windows)]
        let got = unsafe {
            use windows_sys::Win32::System::Threading::GetExitCodeProcess;
            let mut c: u32 = 0;
            if GetExitCodeProcess(self.handle as _, &mut c) != 0 && c != 259 { Some(c as i64) } else { None }
        };
        #[cfg(not(windows))]
        let got = self.child.lock().unwrap().try_wait().ok().flatten().map(|s| s.code().unwrap_or(-1) as i64);
        if got.is_some() {
            *self.code.lock().unwrap() = got;
        }
        got
    }

    pub fn wait(&self, seconds: f64) -> Option<i64> {
        let t0 = Instant::now();
        loop {
            if let Some(c) = self.poll() {
                return Some(c);
            }
            if t0.elapsed().as_secs_f64() >= seconds {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn kill(&self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Threading::TerminateProcess(self.handle as _, 1);
        }
        #[cfg(not(windows))]
        {
            let _ = self.child.lock().unwrap().kill();
        }
    }

    pub fn returncode(&self) -> String {
        self.poll().map(|c| c.to_string()).unwrap_or_else(|| "None".into())
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle as _);
        }
    }
}

/// ツールが起動した子（SymNavi・cscript・PowerShell）を、この exe と一緒に終わるまとまり（ジョブ）に入れる。
/// exe が × で閉じても、落ちても、タスクマネージャーで止められても、OS がジョブの握りを閉じた時に残りを止める
/// （JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE。Python 版では外枠が Python をジョブに入れ、その子も入っていた）。
/// exe 自身は入れない（ブラウザ版が開いたブラウザまで止めないように）。入れられなくても止めない
#[cfg(windows)]
pub fn adopt(process: isize) {
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                                                 SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE};
    static JOB: OnceLock<isize> = OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return 0;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _,
                                         std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32);
        if ok == 0 {
            logsetup::warning(LOG, format!("子プロセスのまとまり（ジョブ）を作れません: {}", std::io::Error::last_os_error()));
            return 0;
        }
        job as isize // 握りは閉じない（exe が終わる時に OS が閉じ、子も止まる）
    });
    if job != 0 && unsafe { AssignProcessToJobObject(job as _, process as _) } == 0 {
        logsetup::warning(LOG, format!("子プロセスをまとまり（ジョブ）に入れられません: {}", std::io::Error::last_os_error()));
    }
}

/// コマンドの文字をそのまま渡して起動する（旧 VBA の Shell と同じ書き方）。
/// 窓は「最小化・フォーカスあり」（vbMinimizedFocus = SW_SHOWMINIMIZED）。SymNavi が確認を出したときに、タスクバーで気づけるように
pub fn start_minimized(command_line: &str, cwd: Option<&Path>) -> std::io::Result<Proc> {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{CreateProcessW, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW};
        let mut si: STARTUPINFOW = std::mem::zeroed();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESHOWWINDOW;
        si.wShowWindow = 2; // SW_SHOWMINIMIZED
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        let mut cmd: Vec<u16> = command_line.encode_utf16().chain(std::iter::once(0)).collect();
        let dir: Option<Vec<u16>> = cwd.map(|d| d.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect());
        let ok = CreateProcessW(std::ptr::null(), cmd.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, 0, std::ptr::null(),
                                dir.as_ref().map(|d| d.as_ptr()).unwrap_or(std::ptr::null()), &si, &mut pi);
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        CloseHandle(pi.hThread);
        adopt(pi.hProcess as isize);
        register(pi.dwProcessId, "SymNavi");
        Ok(Proc { pid: pi.dwProcessId, handle: pi.hProcess as isize, code: Mutex::new(None) })
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", command_line]);
        if let Some(d) = cwd {
            c.current_dir(d);
        }
        let child = c.spawn()?;
        let pid = child.id();
        register(pid, "SymNavi");
        Ok(Proc { pid, child: Mutex::new(child), code: Mutex::new(None) })
    }
}

// ---------------------------------------------------------------- cscript・PowerShell
/// 埋め込みの台本（VBScript・PowerShell）。Python 版と同じファイルを exe に入れ、使う時に作業フォルダへ書き出す
pub const SYMNAVI_DDE_VBS: &[u8] = include_bytes!("../../../../../actuals/symnavi/extract/vbs/symnavi_dde.vbs");
pub const XLS_TO_TSV_VBS: &[u8] = include_bytes!("../../../../../actuals/symnavi/extract/vbs/xls_to_tsv.vbs");
pub const NAVI_API_PS1: &[u8] = include_bytes!("../../../../../actuals/symnavi/extract/ps/navi_api.ps1");

/// 台本を <作業フォルダ>\scripts に書き出す（中身が同じなら書かない）
pub fn script_file(work: &Path, name: &str, body: &[u8]) -> std::io::Result<PathBuf> {
    let dir = work.join("scripts");
    std::fs::create_dir_all(&dir)?;
    let p = dir.join(name);
    if std::fs::read(&p).ok().as_deref() != Some(body) {
        let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
        std::fs::write(&tmp, body)?;
        std::fs::rename(&tmp, &p)?;
    }
    Ok(p)
}

/// 出力を 1 行ずつ読みながら動かす（行ごとに on_line。on_line がエラーを返したらその場で止める）
pub struct Running {
    pub pid: u32,
    child: std::process::Child,
}

pub fn spawn_piped(program: &str, args: &[String], envs: &[(String, String)], what: &'static str) -> std::io::Result<Running> {
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in envs {
        c.env(k, v);
    }
    no_window(&mut c);
    let child = c.spawn()?;
    let pid = child.id();
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        adopt(child.as_raw_handle() as isize);
    }
    register(pid, what);
    Ok(Running { pid, child })
}

impl Running {
    /// 標準出力と標準エラーを合わせた行（Python の stderr=STDOUT）を順に渡す。最後に終了コード
    pub fn lines(&mut self, on_raw: &mut dyn FnMut(&[u8]) -> Result<(), ExtractError>) -> Result<(), ExtractError> {
        let out = self.child.stdout.take();
        let err = self.child.stderr.take();
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        let mut readers = vec![];
        for s in [out.map(|o| Box::new(o) as Box<dyn std::io::Read + Send>), err.map(|e| Box::new(e) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
            let tx = tx.clone();
            readers.push(std::thread::spawn(move || {
                let mut r = BufReader::new(s);
                loop {
                    let mut buf = Vec::new();
                    match r.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if tx.send(buf).is_err() {
                                break;
                            }
                        }
                    }
                }
            }));
        }
        drop(tx);
        for line in rx.iter() {
            on_raw(&line)?;
        }
        for r in readers {
            let _ = r.join();
        }
        Ok(())
    }

    pub fn wait(&mut self, seconds: f64) -> Option<i32> {
        let t0 = Instant::now();
        loop {
            if let Ok(Some(s)) = self.child.try_wait() {
                return Some(s.code().unwrap_or(-1));
            }
            if t0.elapsed().as_secs_f64() >= seconds {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        unregister(self.pid);
    }
}

/// cscript.exe で VBScript を実行し、終了コードと標準出力を扱う
pub struct VbsRunner {
    /// 試験用: VBScript を使えないものとして動く（Windows 以外と同じ）
    pub offline: bool,
    pub path: String,
    pub timeout_sec: f64,
    pub work: PathBuf,
}

impl VbsRunner {
    /// VBScript を実行し、標準出力を 1 行ずつ on_line に渡す（進捗表示用）
    pub fn run(&self, name: &str, body: &[u8], args: &[String], on_line: &mut dyn FnMut(&str) -> Result<(), ExtractError>) -> Result<String, ExtractError> {
        let stem = name.trim_end_matches(".vbs");
        if !cfg!(windows) || self.offline {
            return Err(ExtractError::new("VBScript の実行は Windows でのみ可能です（検証には extract.mode=tsv_dir を使ってください）", "ENV-002"));
        }
        let script = script_file(&self.work, name, body).map_err(|e| ExtractError::new(format!("VBScript を書き出せません: {e}"), "ENV-002"))?;
        let cscript = if self.path.is_empty() { "cscript.exe".to_string() } else { self.path.clone() };
        let mut cmd: Vec<String> = vec!["//Nologo".into(), script.to_string_lossy().to_string()];
        cmd.extend(args.iter().cloned());
        logsetup::info(LOG, format!("cscript: {cscript} {}", cmd.join(" ")));
        let mut p = spawn_piped(&cscript, &cmd, &[], "cscript").map_err(|_| ExtractError::new(format!("cscript が見つかりません: {cscript}"), "ENV-002"))?;
        let deadline = Instant::now() + Duration::from_secs_f64(self.timeout_sec);
        let mut lines: Vec<String> = vec![];
        let timeout_err = || ExtractError::new(format!("VBScript がタイムアウトしました ({}s): {name}", self.timeout_sec as i64), "SYM-005");
        let read = p.lines(&mut |raw| {
            let line = decode_out(raw).trim_end_matches(['\r', '\n']).to_string();
            if !line.trim().is_empty() {
                lines.push(line.clone());
                logsetup::info(LOG, format!("  [{stem}] {line}"));
                on_line(&line)?;
            }
            if Instant::now() > deadline {
                return Err(timeout_err());
            }
            Ok(())
        });
        if let Err(e) = read {
            // on_line から止められた（SymNavi がエラーを出した等）。cscript を残さない
            p.kill();
            return Err(e);
        }
        let left = deadline.saturating_duration_since(Instant::now()).as_secs_f64().max(1.0);
        let Some(rc) = p.wait(left) else {
            p.kill();
            return Err(timeout_err());
        };
        let out = lines.join("\n");
        if rc != 0 {
            let code = if stem == "xls_to_tsv" { "XLS-001" } else if rc == 3 { "RNE-001" } else { "SYM-099" };
            let t = out.trim();
            let tail: String = { let c: Vec<char> = t.chars().collect(); c[c.len().saturating_sub(500)..].iter().collect() };
            return Err(ExtractError::new(format!("VBScript が失敗しました ({name} rc={rc}): {tail}"), code));
        }
        Ok(out)
    }
}

/// ほかのプログラムが書き込みのために開いていなければ true（Windows 以外は常に true）。
/// 共有なしで開いてみて、共有違反なら SymNavi がまだ書いている
pub fn file_released(path: &Path) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, OPEN_EXISTING};
        let w: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
        let h = CreateFileW(w.as_ptr(), GENERIC_READ, 0, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut());
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return false;
        }
        CloseHandle(h);
        true
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}
