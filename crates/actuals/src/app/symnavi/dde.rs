//! DDE クライアント（Windows の DDEML を直接呼ぶ。Excel 不要）。Python 版 actuals/symnavi/extract/dde.py を移したもの。
//!
//! 旧 VBA は Excel の DDEInitiate / DDEExecute を使っていた。Excel 経由だと命令が「処理された」のか「受け流された」のか
//! 分からないので、DDEML（user32.dll）を直接使う。命令ごとに 受け付けた / 忙しい / 処理しなかった / 時間切れ が分かる。
//!
//! DDEML は「初期化したスレッド」で全部の呼び出しを行い、待つ間もそのスレッドのメッセージを流す必要がある。待ちには pump() を使う。
use std::time::{Duration, Instant};

pub const BUSY: u32 = 0x4001;
pub const NOTPROCESSED: u32 = 0x4009;
pub const EXECACKTIMEOUT: u32 = 0x4005;
pub const SERVER_DIED: u32 = 0x400E;

pub fn err_name(code: u32) -> String {
    let n = match code {
        0x0000 => "NO_ERROR",
        0x4000 => "ADVACKTIMEOUT",
        0x4001 => "BUSY",
        0x4002 => "DATAACKTIMEOUT",
        0x4003 => "DLL_NOT_INITIALIZED",
        0x4004 => "DLL_USAGE",
        0x4005 => "EXECACKTIMEOUT",
        0x4006 => "INVALIDPARAMETER",
        0x4007 => "LOW_MEMORY",
        0x4008 => "MEMORY_ERROR",
        0x4009 => "NOTPROCESSED",
        0x400A => "NO_CONV_ESTABLISHED",
        0x400B => "POKEACKTIMEOUT",
        0x400C => "POSTMSG_FAILED",
        0x400D => "REENTRANCY",
        0x400E => "SERVER_DIED",
        0x400F => "SYS_ERROR",
        0x4010 => "UNADVACKTIMEOUT",
        0x4011 => "UNFOUND_QUEUE_ID",
        _ => return format!("0x{code:04X}"),
    };
    n.to_string()
}

#[derive(Debug)]
pub struct DdeError(pub String, pub u32);

/// DDE の相手との会話（本物は Windows の DDEML。試験では差し替える）
pub trait Dde {
    fn last_error(&self) -> u32;
    fn connect(&mut self, service: &str, topic: &str) -> bool;
    /// (受け付けたか, 結果フラグ, DMLERR)
    fn execute(&mut self, command: &str, timeout_ms: u32) -> (bool, u32, u32);
    /// 待つ間もこのスレッドのメッセージを流す
    fn pump(&mut self, seconds: f64);
    fn close(&mut self);
}

pub const RETRY_INTERVAL_SEC: f64 = 0.5;

/// 命令を送る。「忙しい」「処理しない」と返されたら retry_sec まで送り直す。
///
/// 実機の SymNavi は、起動して「Navigator クライアント」の小窓を出した直後（ログイン中とみられる）は
/// 命令を NOTPROCESSED で断る。旧 VBA（Excel 経由）ではこの返事が見えず、受け付けられたように見えていた。
#[allow(clippy::too_many_arguments)]
pub fn execute_with_retry(api: &mut dyn Dde, command: &str, timeout_ms: u32, retry_sec: f64, log_line: &dyn Fn(&str), name: &str,
                          cancel: Option<&dyn Fn() -> bool>, mut on_retry: Option<&mut dyn FnMut(u32, f64, &str)>) -> (bool, u32, u32) {
    let t0 = Instant::now();
    let mut tries = 0;
    loop {
        tries += 1;
        let ts = Instant::now();
        let (ok, res, err) = api.execute(command, timeout_ms);
        let took = ts.elapsed().as_secs_f64();
        let waited = t0.elapsed().as_secs_f64();
        if ok {
            log_line(&format!("cmd {name} ok sec={took:.1} tries={tries} waited={waited:.1} flags=0x{res:04X}"));
            return (ok, res, err);
        }
        if (err == BUSY || err == NOTPROCESSED) && waited < retry_sec && !cancel.map(|c| c()).unwrap_or(false) {
            log_line(&format!("cmd {name} {} tries={tries} waited={waited:.1} (retry)", err_name(err).to_lowercase()));
            if let Some(f) = on_retry.as_mut() {
                f(tries, waited, &err_name(err));
            }
            api.pump(RETRY_INTERVAL_SEC);
            continue;
        }
        log_line(&format!("cmd {name} error={} sec={took:.1} tries={tries} waited={waited:.1}", err_name(err)));
        return (ok, res, err);
    }
}

pub fn sleep(seconds: f64) {
    if seconds > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(seconds));
    }
}

#[cfg(windows)]
pub use win::Win32Dde;

#[cfg(windows)]
mod win {
    use super::{Dde, DdeError};
    use std::time::Instant;
    use windows_sys::Win32::System::DataExchange::{
        DdeClientTransaction, DdeConnect, DdeCreateStringHandleA, DdeDisconnect, DdeFreeDataHandle, DdeFreeStringHandle,
        DdeGetLastError, DdeInitializeA, DdeUninitialize, APPCMD_CLIENTONLY, CP_WINANSI, HCONV, HDDEDATA, HSZ, XTYP_EXECUTE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};

    unsafe extern "system" fn callback(_t: u32, _f: u32, _c: HCONV, _h1: HSZ, _h2: HSZ, _d: HDDEDATA, _a: usize, _b: usize) -> HDDEDATA {
        std::ptr::null_mut() // クライアントだけなので何もしない
    }

    /// Windows の ANSI（日本語版はシフト JIS）の文字にする（Python の "mbcs"。SymNavi のような古いアプリと同じ文字コードで送る）
    pub fn ansi(s: &str) -> Vec<u8> {
        use windows_sys::Win32::Globalization::{WideCharToMultiByte, CP_ACP};
        let w: Vec<u16> = s.encode_utf16().collect();
        if w.is_empty() {
            return vec![0];
        }
        unsafe {
            let n = WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32, std::ptr::null_mut(), 0, std::ptr::null(), std::ptr::null_mut());
            let mut v = vec![0u8; n.max(0) as usize];
            WideCharToMultiByte(CP_ACP, 0, w.as_ptr(), w.len() as i32, v.as_mut_ptr(), n, std::ptr::null(), std::ptr::null_mut());
            v.push(0);
            v
        }
    }

    pub struct Win32Dde {
        inst: u32,
        conv: HCONV,
    }

    // DDEML は初期化したスレッドでだけ使う（Win32Dde はそのスレッドから外へ出さない）
    impl Win32Dde {
        pub fn new() -> Result<Win32Dde, DdeError> {
            let mut inst: u32 = 0;
            let rc = unsafe { DdeInitializeA(&mut inst, Some(callback), APPCMD_CLIENTONLY, 0) };
            if rc != 0 {
                return Err(DdeError(format!("DDE を初期化できません（{}）", super::err_name(rc)), rc));
            }
            Ok(Win32Dde { inst, conv: std::ptr::null_mut() })
        }
    }

    impl Dde for Win32Dde {
        fn last_error(&self) -> u32 {
            unsafe { DdeGetLastError(self.inst) }
        }

        fn connect(&mut self, service: &str, topic: &str) -> bool {
            let (s, t) = (ansi(service), ansi(topic));
            unsafe {
                let hs = DdeCreateStringHandleA(self.inst, s.as_ptr(), CP_WINANSI as i32);
                let ht = DdeCreateStringHandleA(self.inst, t.as_ptr(), CP_WINANSI as i32);
                let conv = DdeConnect(self.inst, hs, ht, std::ptr::null());
                DdeFreeStringHandle(self.inst, hs);
                DdeFreeStringHandle(self.inst, ht);
                self.conv = conv;
            }
            !self.conv.is_null()
        }

        fn execute(&mut self, command: &str, timeout_ms: u32) -> (bool, u32, u32) {
            let data = ansi(command);
            let mut res: u32 = 0;
            let h = unsafe { DdeClientTransaction(data.as_ptr(), data.len() as u32, self.conv, std::ptr::null_mut(), 0, XTYP_EXECUTE, timeout_ms, &mut res) };
            let ok = !h.is_null();
            let err = if ok { 0 } else { self.last_error() };
            if ok && h as usize != 1 {
                // 同期の実行は TRUE(1) を返す。データハンドルが来たら解放する
                unsafe { DdeFreeDataHandle(h) };
            }
            (ok, res, err)
        }

        fn pump(&mut self, seconds: f64) {
            let end = Instant::now() + std::time::Duration::from_secs_f64(seconds.max(0.0));
            loop {
                unsafe {
                    let mut m: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&m);
                        DispatchMessageW(&m);
                    }
                }
                let now = Instant::now();
                if now >= end {
                    return;
                }
                std::thread::sleep((end - now).min(std::time::Duration::from_millis(50)));
            }
        }

        fn close(&mut self) {
            unsafe {
                if !self.conv.is_null() {
                    DdeDisconnect(self.conv);
                }
                self.conv = std::ptr::null_mut();
                if self.inst != 0 {
                    DdeUninitialize(self.inst);
                    self.inst = 0;
                }
            }
        }
    }

    impl Drop for Win32Dde {
        fn drop(&mut self) {
            self.close();
        }
    }
}
