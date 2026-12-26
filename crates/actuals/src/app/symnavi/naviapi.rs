//! Navigator 拡張 API（C:\NAVICL\Rtl\SymNaviA.dll）で問い合わせを実行する。Python 版 extract/naviapi.py の run_probe を移したもの。
//!
//! SymNaviA.dll は 32 bit の DLL なので、64 bit の exe からは読み込めない。Windows 標準の 32 bit PowerShell
//! （%SystemRoot%\SysWOW64\WindowsPowerShell\v1.0\powershell.exe）を仲介役にし、navi_api.ps1（exe に入れてある）を実行する。
//! 追加のインストールは要らない。パスワードはコマンドの引数ではなく、子プロセスの環境変数で渡す。
//!
//!   exe ── powershell.exe（32 bit）── Add-Type（P/Invoke）── SymNaviA.dll ── Navigator Server
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value as J};

use super::procs;
use super::tsv::NaviApiError;
use crate::app::credentials::Cred;
use crate::app::logsetup;

const LOG: &str = "actuals.symnavi.extract.naviapi";

pub fn powershell32() -> PathBuf {
    let root = std::env::var("SystemRoot").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("SysWOW64").join("WindowsPowerShell").join("v1.0").join("powershell.exe")
}

/// SymNavi.exe（…\bin）から見た SymNaviA.dll（…\Rtl）
pub fn api_dll(symnavi_exe: &str) -> PathBuf {
    let p = Path::new(symnavi_exe);
    p.parent().and_then(|b| b.parent()).unwrap_or(Path::new("")).join("Rtl").join("SymNaviA.dll")
}

/// 実行ポリシーで .ps1 が止められていても動くよう、短い起動文だけをコマンドで渡し、本体は文字として読んで実行する
pub fn bootstrap() -> String {
    let cmd = "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; Invoke-Expression ([IO.File]::ReadAllText($env:RNE_NAVI_PS1, [Text.Encoding]::UTF8))";
    let b: Vec<u8> = cmd.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64(&b)
}

fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for ch in b.chunks(3) {
        let v = ch.iter().enumerate().fold(0u32, |a, (i, x)| a | (*x as u32) << (16 - 8 * i));
        for k in 0..4 {
            if k <= ch.len() {
                out.push(A[((v >> (18 - 6 * k)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// jobs = [{"tag", "rne", "out"}]。戻り値は ps1 の結果（steps / jobs / error ほか）
pub fn run_probe(symnavi_exe: &str, server: &str, cred: &Cred, jobs: &[J], work: &Path, timeout_sec: f64) -> Result<Map<String, J>, NaviApiError> {
    if !cfg!(windows) {
        return Err(NaviApiError("拡張 API は Windows でのみ使えます".into()));
    }
    let ps = powershell32();
    let dll = api_dll(symnavi_exe);
    if !ps.is_file() {
        return Err(NaviApiError(format!("32 bit の PowerShell がありません: {}", ps.display())));
    }
    if !dll.is_file() {
        return Err(NaviApiError(format!("拡張 API の DLL がありません: {}", dll.display())));
    }
    std::fs::create_dir_all(work).map_err(|e| NaviApiError(e.to_string()))?;
    let script = procs::script_file(work, "navi_api.ps1", procs::NAVI_API_PS1).map_err(|e| NaviApiError(format!("navi_api.ps1 を書き出せません: {e}")))?;
    let stamp = format!("{}_{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0), std::process::id());
    let jobs_file = work.join(format!("navi_api_jobs_{stamp}.json"));
    let result_file = work.join(format!("navi_api_result_{stamp}.json"));
    std::fs::write(&jobs_file, serde_json::to_string(&J::Array(jobs.to_vec())).unwrap_or_default()).map_err(|e| NaviApiError(e.to_string()))?;
    let bin = Path::new(symnavi_exe).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let env: Vec<(String, String)> = [
        ("RNE_NAVI_PS1", script.to_string_lossy().to_string()), ("RNE_NAVI_DLL", dll.to_string_lossy().to_string()), ("RNE_NAVI_BIN", bin),
        ("RNE_NAVI_ID", cred.id.clone()), ("RNE_NAVI_PASS", cred.pass.clone()), ("RNE_NAVI_SERVER", server.to_string()),
        ("RNE_NAVI_JOBS", jobs_file.to_string_lossy().to_string()), ("RNE_NAVI_RESULT", result_file.to_string_lossy().to_string()),
    ].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    let args: Vec<String> = ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"].iter().map(|s| s.to_string()).chain([bootstrap()]).collect();
    logsetup::info(LOG, format!("拡張 API を呼びます: {}（{} 本、32 bit PowerShell、DLL {}）", ps.display(), jobs.len(), dll.display()));
    let t0 = Instant::now();
    let cleanup_jobs = || {
        let _ = std::fs::remove_file(&jobs_file);
    };
    let mut proc = match procs::spawn_piped(&ps.to_string_lossy(), &args, &env, "PowerShell") {
        Ok(p) => p,
        Err(e) => {
            cleanup_jobs();
            return Err(NaviApiError(format!("PowerShell を起動できません: {e}")));
        }
    };
    // 何も出力しないまま止まっても必ず終わらせる（出力の読み取りは、出力が無いと戻らない）
    let timed_out = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    {
        let (to, dn, pid) = (timed_out.clone(), done.clone(), proc.pid);
        std::thread::spawn(move || {
            let t0 = Instant::now();
            while t0.elapsed().as_secs_f64() < timeout_sec {
                if dn.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            if !dn.load(Ordering::Relaxed) {
                to.store(true, Ordering::Relaxed);
                procs::terminate(pid);
            }
        });
    }
    let mut lines: Vec<String> = vec![];
    let _ = proc.lines(&mut |raw| {
        let line = procs::decode_out(raw).trim_end_matches(['\r', '\n']).to_string();
        if line.starts_with("#< CLIXML") || line.starts_with("<Objs ") {
            return Ok(()); // PowerShell の進み具合の記録（中身は無い）
        }
        if !line.trim().is_empty() {
            logsetup::info(LOG, format!("  [api] {line}"));
            lines.push(line);
        }
        Ok(())
    });
    let rc = proc.wait(30.0);
    done.store(true, Ordering::Relaxed);
    if proc.alive() {
        proc.kill();
    }
    cleanup_jobs();
    if timed_out.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&result_file);
        let last: String = lines.last().map(|l| l.chars().take(200).collect()).unwrap_or_default();
        return Err(NaviApiError(format!("拡張 API の測定が {timeout_sec:.0} 秒で終わらないため止めました（最後の出力: {last}）")));
    }
    let read = std::fs::read(&result_file).ok().and_then(|b| {
        let b = b.strip_prefix(b"\xef\xbb\xbf").map(|x| x.to_vec()).unwrap_or(b);
        serde_json::from_slice::<J>(&b).ok()
    });
    let _ = std::fs::remove_file(&result_file);
    let Some(J::Object(mut result)) = read else {
        let tail = lines[lines.len().saturating_sub(5)..].join(" / ");
        let tail: String = { let c: Vec<char> = tail.chars().collect(); c[c.len().saturating_sub(400)..].iter().collect() };
        return Err(NaviApiError(format!("拡張 API の結果がありません（rc={}）: {tail}", rc.map(|c| c.to_string()).unwrap_or_else(|| "None".into()))));
    };
    let secs = (t0.elapsed().as_secs_f64() * 10.0).round_ties_even() / 10.0;
    result.insert("seconds".into(), serde_json::json!(secs));
    Ok(result)
}
