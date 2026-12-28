//! 倉入実績集計（1 つの exe）。業務の処理も画面の外枠も Rust で、Python は使わない。
//!
//! 【モード】（引数で分ける。詳しくは actuals::entry）
//!
//! - 引数なし: **デスクトップ版**（窓。Start.vbs）
//! - `--browser`: ブラウザ版（予備。127.0.0.1 で待ち受けてブラウザで開く。start.bat）
//! - `--stop`: 動いている画面を終了（stop.bat）
//! - `--import-workbook <旧ブック.xlsm>`: 旧ブックからの移行
//!
//! 【役割の分け方】
//!
//! - **ここ（src-tauri）**: 窓・二重起動の防止・終了の確認・フォルダ/ファイルを選ぶ窓（Windows 標準）・起動の記録
//! - **crates/actuals**: 判定・計算・集計・取り込み・SymNavi・ログ・画面の API（ブラウザ版と同じもの）
//! - **JS（crates/actuals/web/static/js）**: 画面の操作（デスクトップ版のときだけ「選ぶ…」を外枠に頼む）
//!
//! 【ポートを使わない】
//! 画面（WebView）は独自の宛先 `app://localhost/`（Windows では `http://app.localhost/`）を読む。
//! その要求をここで受けて、同じプロセスの中で画面の API（actuals::web::handle）に渡す。127.0.0.1 で待ち受けないので、
//! ポートの取り合い・プロキシ・セキュリティ製品に左右されない。
//!
//! 【ブラウザ版と同時に動かさない】
//! ブラウザ版と同じ `web.lock` を取り合う。ブラウザ版が動いていれば起動せず、窓にその理由を出す（ブラウザ版には触らない）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod pages;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use actuals::entry::{self, Cmd, Desktop, Fatal};
use actuals::web::{Req, Resp};

use tauri::http::{Request, Response};
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult};

/// 本文の上限（壊れた要求で巨大な読み込みをしない。画面の API はさらに小さい上限を持つ）
const MAX_BODY: usize = 64 * 1024 * 1024;
const TOO_LARGE_MESSAGE: &str = "64MB を超えるものは渡せません。";

/// 画面の宛先の名前。actuals::web の `DESKTOP_HOSTS` と揃える
const SCHEME: &str = "app";
const TITLE: &str = "倉入実績集計";
/// ログの決まり(all-tools と同じ): ツール ID のフォルダに、ツール ID で始まり PC 名の入った名前で書く
const TOOL_ID: &str = "actualsdashboard";

fn origin() -> String {
    if cfg!(windows) {
        format!("http://{SCHEME}.localhost")
    } else {
        format!("{SCHEME}://localhost")
    }
}

fn app_url(path: &str) -> tauri::Url {
    format!("{}{}", origin(), path).parse().expect("app url")
}

fn is_app_url(url: &tauri::Url) -> bool {
    url.as_str().starts_with(&origin())
}

/// この PC のデータの場所（actuals の `Paths::default_paths()` と同じ決め方）
fn data_root() -> PathBuf {
    if let Ok(dir) = std::env::var("ACTUALS_DASHBOARD_HOME") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir.trim());
        }
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
    PathBuf::from(home).join("ActualsDashboard")
}

fn log_hint() -> String {
    data_root().join("logs").join(TOOL_ID).display().to_string()
}

/// ファイル名に入れる PC 名（使えない字と空白は `_`。actuals の logsetup と同じ）
fn pc_name() -> String {
    let raw = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
    let raw = if raw.trim().is_empty() {
        std::fs::read_to_string("/etc/hostname").unwrap_or_default()
    } else {
        raw
    };
    let out: String = raw
        .trim()
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || c.is_whitespace() { '_' } else { c })
        .collect();
    let out = out.trim_matches('_').to_string();
    if out.is_empty() { "PC".into() } else { out }
}

/// 起動の記録: `<この PC の logs>\actualsdashboard\actualsdashboard_起動_<PC>_<YYYYMMDD>.log`。
/// 窓の外枠のこと（起動できない理由・終了）を残す。
/// 書けなくても止めない。
fn launch_log(line: &str) {
    let now = chrono::Local::now();
    let dir = data_root().join("logs").join(TOOL_ID);
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{TOOL_ID}_起動_{}_{}.log", pc_name(), now.format("%Y%m%d")));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{} [exe {}] {}", now.format("%Y-%m-%d %H:%M:%S%.3f"), std::process::id(), line);
    }
}

/// **2つ目を起動させない**ための錠(OS のファイルロック)。落ちても OS が外すので残らない。
fn take_instance_lock() -> Option<std::fs::File> {
    let dir = data_root().join("runtime");
    let _ = std::fs::create_dir_all(&dir);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("desktop.lock"))
        .ok()?;
    match file.try_lock() {
        Ok(()) => Some(file),
        Err(_) => None,
    }
}

fn html(status: u16, body: String) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header("Content-Type", "text/html; charset=utf-8")
        .header("Cache-Control", "no-store")
        .body(body.into_bytes())
        .unwrap()
}

fn json_error(status: u16, code: &str, message: &str) -> Response<Vec<u8>> {
    let body = serde_json::json!({"error": {"code": code, "message": message}});
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(serde_json::to_vec(&body).unwrap())
        .unwrap()
}

/// 動いている中身。起動できなかった時は理由
enum Core {
    Running(Desktop),
    Failed(Fatal),
}

type Shared = Arc<Mutex<Option<Core>>>;

fn call(core: &Shared, method: &str, path: &str, query: &str, headers: Vec<(String, String)>, body: Vec<u8>) -> Result<Resp, Option<Fatal>> {
    let guard = core.lock().unwrap();
    match guard.as_ref() {
        Some(Core::Running(d)) => {
            let app = d.app.clone();
            drop(guard); // 長い処理の間も他の要求を通す
            Ok(actuals::web::handle(&app, Req { method: method.into(), path: path.into(), query: query.into(), headers, body }))
        }
        Some(Core::Failed(f)) => Err(Some(f.clone())),
        None => Err(None),
    }
}

/// 画面からの要求 1 件を画面の API へ渡す。
fn handle(core: &Shared, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let uri = request.uri().clone();
    let path = uri.path().to_string();
    let wants_page = request.method() == "GET" && !path.starts_with("/api/") && !path.contains('.');

    let host = uri.host().unwrap_or("app.localhost").to_string();
    let mut headers: Vec<(String, String)> = request
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_string(), v.to_str().ok()?.to_string())))
        .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
        .collect();
    headers.push(("Host".into(), host));

    if request.body().len() > MAX_BODY {
        return json_error(413, "too_large", TOO_LARGE_MESSAGE);
    }
    let method = request.method().as_str().to_string();
    match call(core, &method, &path, uri.query().unwrap_or(""), headers, request.into_body()) {
        Ok(reply) if wants_page && (300..400).contains(&reply.status) => {
            let target = reply
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .map(|(_, v)| v.clone())
                .unwrap_or_else(|| "/".into());
            html(200, pages::moving_to(&target))
        }
        Ok(reply) => {
            let mut builder = Response::builder().status(reply.status);
            for (k, v) in &reply.headers {
                if k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("transfer-encoding") {
                    continue;
                }
                builder = builder.header(k.as_str(), v.as_str());
            }
            builder.body(reply.body).unwrap_or_else(|_| json_error(500, "bad_reply", "応答を組み立てられませんでした"))
        }
        Err(None) if wants_page || path == "/" => html(200, pages::starting()),
        Err(None) => json_error(503, "starting", "起動しています。しばらくしてからもう一度試してください。"),
        Err(Some(f)) if wants_page || path == "/" => html(503, pages::failure(Some(&f), &log_hint())),
        Err(Some(f)) => json_error(503, "not_started", &f.message),
    }
}

// ------------------------------------------------------------------
// 画面から呼ぶもの(`crates/actuals/web/static/js/picker.js`)
// ------------------------------------------------------------------
/// 「選ぶ…」: Windows 標準のフォルダ・ファイルを選ぶ窓。選んだフルパス(やめたら None)。
/// `ext` は ".rne" や ".exe" のような拡張子(ファイルの時の絞り込み)。
#[tauri::command]
async fn pick_path(app: AppHandle, kind: String, ext: String, start: String, title: String) -> Result<Option<String>, String> {
    let mut dialog = app.dialog().file();
    if !title.is_empty() {
        dialog = dialog.set_title(title);
    }
    let start_dir = {
        let p = PathBuf::from(start.trim());
        if p.is_dir() { Some(p) } else { p.parent().filter(|d| d.is_dir()).map(Path::to_path_buf) }
    };
    if let Some(dir) = start_dir {
        dialog = dialog.set_directory(dir);
    }
    let picked = if kind == "dir" {
        dialog.blocking_pick_folder()
    } else {
        let exts: Vec<String> = ext
            .split(',')
            .map(|e| e.trim().trim_start_matches('.').to_string())
            .filter(|e| !e.is_empty())
            .collect();
        if !exts.is_empty() {
            let refs: Vec<&str> = exts.iter().map(String::as_str).collect();
            dialog = dialog.add_filter(exts.join(", "), &refs);
        }
        dialog.blocking_pick_file()
    };
    Ok(picked.and_then(|p| p.into_path().ok()).map(|p| p.display().to_string()))
}

// ------------------------------------------------------------------
// 終わり方
// ------------------------------------------------------------------
static CONFIRMING: AtomicBool = AtomicBool::new(false);
const QUIT_YES: &str = "終了する";
const QUIT_NO: &str = "やめる";

/// 窓の × / stop.bat の「閉じて」。**画面の「終了」と同じ確認を通る**(データ更新の実行中なら訊く)。
fn confirm_close(app: AppHandle, core: Shared) {
    if CONFIRMING.swap(true, Ordering::SeqCst) {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        return;
    }
    thread::spawn(move || {
        // 画面の「終了」と同じ道（宛先と合言葉も画面と同じに付ける）
        let token = match core.lock().unwrap().as_ref() {
            Some(Core::Running(d)) => d.app.token.clone(),
            _ => String::new(),
        };
        let json = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            ("Host".to_string(), "app.localhost".to_string()),
            ("X-Tool-Token".to_string(), token),
        ];
        match call(&core, "POST", "/api/shutdown", "", json.clone(), b"{}".to_vec()) {
            // データ更新の実行中などで断られた(422 / 409)。理由を見せて訊く
            Ok(reply) if reply.status == 422 || reply.status == 409 => {
                let message = refusal_message(&reply.body);
                let answer = app
                    .dialog()
                    .message(format!("{message}\n\n中断して終了しますか?"))
                    .title(TITLE)
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom(QUIT_YES.into(), QUIT_NO.into()))
                    .blocking_show_with_result();
                if chose_quit(&answer) {
                    let _ = call(&core, "POST", "/api/shutdown", "", json, br#"{"force": true}"#.to_vec());
                    exit_soon(app);
                } else {
                    CONFIRMING.store(false, Ordering::SeqCst);
                }
            }
            _ => exit_soon(app),
        }
    });
}

/// 断りの文(`{"error": {"message": …}}`)。読めなければ決まった文
fn refusal_message(body: &[u8]) -> String {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "実行中の処理があります。".into())
}

/// 「終了する」をはっきり押した時だけ真(窓が出せなかった・× で閉じた・知らない答えは「やめる」)
fn chose_quit(answer: &MessageDialogResult) -> bool {
    match answer {
        MessageDialogResult::Custom(label) => label == QUIT_YES,
        MessageDialogResult::Ok => true,
        _ => false,
    }
}

fn exit_soon(app: AppHandle) {
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(1500));
        app.exit(0);
    });
}

/// 窓の無い exe（windows_subsystem）でも、start.bat・stop.bat の黒い窓に文字を出す。
/// 標準出力がすでにパイプかファイル（ランチャー・launcher_check.bat の取り込み）のときは呼ばない（呼ぶと通知が届かないおそれ）
fn attach_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_UNKNOWN};
        use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE};
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        let redirected = !h.is_null() && h != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE && GetFileType(h) != FILE_TYPE_UNKNOWN;
        if !redirected {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match entry::parse_command(&argv) {
        Ok(c) => c,
        Err(e) => {
            attach_console();
            actuals::control::err_line(&format!("{e}\n\n{}", entry::USAGE));
            std::process::exit(2);
        }
    };
    if cmd != Cmd::Desktop {
        attach_console();
        let console = std::io::IsTerminal::is_terminal(&std::io::stdout());
        let rc = entry::run(&cmd, &argv, console);
        actuals::app::logsetup::at_exit();
        std::process::exit(rc);
    }
    // ランチャー管理下: 同じモードが動いていれば ready（reused）、別のモードなら error を出して窓を作らずに終わる
    if let Some(rc) = entry::desktop_precheck() {
        std::process::exit(rc);
    }
    desktop();
}

fn desktop() {
    launch_log(&format!("起動: {TITLE} デスクトップ版 {}", env!("CARGO_PKG_VERSION")));
    let core: Shared = Arc::new(Mutex::new(None));

    let for_protocol = core.clone();
    let for_close = core.clone();
    let for_setup = core.clone();
    let for_exit = core.clone();

    let app = tauri::Builder::default()
        // 2つ目を開こうとしたら、開いている窓を前に出すだけ
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .register_asynchronous_uri_scheme_protocol(SCHEME, move |_ctx, request, responder| {
            let core = for_protocol.clone();
            thread::spawn(move || responder.respond(handle(&core, request)));
        })
        .invoke_handler(tauri::generate_handler![pick_path])
        .on_window_event(move |window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    confirm_close(window.app_handle().clone(), for_close.clone());
                }
            }
        })
        .setup(move |app| {
            match take_instance_lock() {
                Some(lock) => {
                    Box::leak(Box::new(lock));
                }
                None => {
                    launch_log("起動しません: デスクトップ版がもう動いています(その窓を前に出します)");
                    app.handle().exit(0);
                    return Ok(());
                }
            }
            let handle = app.handle().clone();
            let started = match entry::desktop_start() {
                Ok(d) => {
                    // 画面の「終了」: 窓を閉じる。放置では終わらない（ブラウザ版の自動終了は無し。Python 版と同じ）
                    *d.app.on_shutdown.lock().unwrap() = Some(Box::new(move || handle.exit(0)));
                    launch_log("中身を起動しました");
                    Core::Running(d)
                }
                Err(f) => {
                    launch_log(&format!("起動できません: {} / {}", f.message, f.hint));
                    if actuals::control::launcher() {
                        // ランチャー管理下では理由の窓を出さない（通知 error・ready は desktop_start が出した）
                        actuals::app::logsetup::at_exit();
                        std::process::exit(if f.rc == 5 && f.message.contains("もう動いています") { 0 } else { f.rc });
                    }
                    Core::Failed(f)
                }
            };
            *for_setup.lock().unwrap() = Some(started);

            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(app_url("/")));
            // 試験のときだけ（ACTUALS_E2E_CDP_PORT）: 画面を外から操作できる口を 127.0.0.1 に開ける（e2e/ui_check.mjs）。
            // ふだんは開けない（デスクトップ版はポートを使わない）。前の 3 つは wry の既定と同じ
            if let Ok(port) = std::env::var("ACTUALS_E2E_CDP_PORT") {
                if let Ok(port) = port.trim().parse::<u16>() {
                    builder = builder.additional_browser_args(&format!(
                        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={port} --remote-debugging-address=127.0.0.1"));
                }
            }
            builder
                .title(TITLE)
                .inner_size(1500.0, 950.0)
                .min_inner_size(1200.0, 700.0)
                .center()
                .on_navigation(|url| is_app_url(url))
                .build()?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("アプリを組み立てられませんでした");

    app.run(move |_app, event| {
        if let RunEvent::Exit = event {
            // データ更新の実行中なら中断し（SymNavi・Excel を残さない）、錠を外して終了の記録を残す
            if let Some(Core::Running(mut d)) = for_exit.lock().unwrap().take() {
                d.finish();
            }
            actuals::app::logsetup::at_exit();
            launch_log("終了しました");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 画面の宛先はosで決まる() {
        let url = app_url("/api/month?y=2022");
        assert!(is_app_url(&url));
        assert!(url.as_str().ends_with("/api/month?y=2022"));
        assert!(!is_app_url(&"http://127.0.0.1:8751/".parse().unwrap()));
    }

    #[test]
    fn 終了の確かめは終了するを押したときだけ終わる() {
        assert!(chose_quit(&MessageDialogResult::Custom(QUIT_YES.into())));
        assert!(chose_quit(&MessageDialogResult::Ok));
        assert!(!chose_quit(&MessageDialogResult::Custom(QUIT_NO.into())));
        assert!(!chose_quit(&MessageDialogResult::Cancel));
        assert!(!chose_quit(&MessageDialogResult::Custom("".into())));
    }

    #[test]
    fn 断りの文を読む() {
        assert_eq!(refusal_message(r#"{"error": {"code": "rejected", "message": "データ更新の実行中です。"}}"#.as_bytes()),
                   "データ更新の実行中です。");
        assert_eq!(refusal_message(b"broken"), "実行中の処理があります。");
    }

    #[test]
    fn pc名はファイル名に使える字だけ() {
        std::env::set_var("COMPUTERNAME", "NLM NGY:240638");
        assert_eq!(pc_name(), "NLM_NGY_240638");
        std::env::remove_var("COMPUTERNAME");
    }

    #[test]
    fn データの場所と錠と起動の記録() {
        let dir = std::env::temp_dir().join(format!("ad_desktop_test_{}", std::process::id()));
        std::env::set_var("ACTUALS_DASHBOARD_HOME", &dir);
        assert_eq!(data_root(), dir);
        let first = take_instance_lock();
        assert!(first.is_some(), "1つ目は錠を取れる");
        assert!(take_instance_lock().is_none(), "2つ目は取れない");
        drop(first);
        assert!(take_instance_lock().is_some(), "1つ目が終われば取れる");
        launch_log("試験");
        let logs: Vec<String> = std::fs::read_dir(dir.join("logs").join(TOOL_ID))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(logs.iter().any(|n| n.starts_with("actualsdashboard_起動_") && n.ends_with(".log")), "{logs:?}");
        std::env::remove_var("ACTUALS_DASHBOARD_HOME");
    }
}
