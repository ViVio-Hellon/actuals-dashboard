//! ブラウザ版の起動・待ち受け（Axum、127.0.0.1 だけ）と stop.bat の止め方。Python 版 web/server.py の serve・stop_running を移したもの。
//!
//! 【多重起動】 web.lock を取れたプロセスだけがサーバーになる。2 つ目の起動は、動いている画面を開いて終わる。
//!            デスクトップ版が動いていれば、後から開いたブラウザ版が止まる（デスクトップ版には触らない）。
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::response::Response;
use serde_json::{json, Value as J};

use super::process::{self, LocalLock, MODE_BROWSER, MODE_DESKTOP};
use super::{handle, Req, WebApp};
use crate::app::logsetup;
use crate::app::pyjson;
use crate::app::settings::{Paths, APP_ID};

const LOG: &str = "actuals.web";

/// 起動できた時に知らせる（試験・デスクトップ版の外枠が使う）
pub struct Started {
    pub app: Arc<WebApp>,
    pub url: String,
}

#[derive(Default)]
pub struct ServeOpts {
    pub open_browser: bool,
    /// None = 設定の port から port_retry 個、Some(0) = 空いている番号
    pub port: Option<u16>,
    pub ready: Option<std::sync::mpsc::Sender<Started>>,
}

// ---------------------------------------------------------------- 127.0.0.1 への小さな問い合わせ（プロキシを通さない）
pub fn http_call(url: &str, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8], timeout: Duration) -> Option<(u16, Vec<u8>)> {
    let rest = url.strip_prefix("http://")?;
    let hostport = rest.split('/').next()?;
    let addr: SocketAddr = hostport.parse().ok()?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).ok()?;
    s.write_all(body).ok()?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).ok()?;
    let pos = buf.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&buf[..pos]).to_string();
    let status: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
    let mut rest = buf[pos + 4..].to_vec();
    if head.to_lowercase().contains("transfer-encoding: chunked") {
        rest = dechunk(&rest);
    }
    Some((status, rest))
}

fn dechunk(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = b[i..].windows(2).position(|w| w == b"\r\n") {
        let n = usize::from_str_radix(String::from_utf8_lossy(&b[i..i + p]).trim(), 16).unwrap_or(0);
        i += p + 2;
        if n == 0 || i + n > b.len() {
            break;
        }
        out.extend_from_slice(&b[i..i + n]);
        i += n + 2;
    }
    out
}

/// 動いている画面か（app_id が合う時だけ）
pub fn probe(url: &str, timeout: Duration) -> Option<J> {
    let (st, body) = http_call(url.trim_end_matches('/'), "GET", "/api/health", &[], b"", timeout)?;
    if st != 200 {
        return None;
    }
    let info: J = serde_json::from_slice(&body).ok()?;
    (info["app_id"] == APP_ID).then_some(info)
}

// ---------------------------------------------------------------- Axum
async fn route(State(app): State<Arc<WebApp>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let body = to_bytes(body, 64 * 1024 * 1024).await.map(|b| b.to_vec()).unwrap_or_default();
    let r = Req {
        method: parts.method.as_str().to_string(),
        path: parts.uri.path().to_string(),
        query: parts.uri.query().unwrap_or("").to_string(),
        headers: parts.headers.iter().map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).to_string())).collect(),
        body,
    };
    // 画面の処理は重いもの（集計・取り込み）があるので、別の糸で動かす
    let out = tokio::task::spawn_blocking(move || handle(&app, r)).await;
    let resp = match out {
        Ok(r) => r,
        Err(_) => super::Resp::json(500, &json!({"error": {"code": "unexpected", "message": "応答を作れませんでした"}})),
    };
    let mut b = Response::builder().status(StatusCode::from_u16(resp.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR));
    for (k, v) in &resp.headers {
        if k.eq_ignore_ascii_case("content-length") {
            continue;
        }
        if let (Ok(k), Ok(v)) = (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(v)) {
            b = b.header(k, v);
        }
    }
    b.header("Server", "ActualsDashboard").body(Body::from(resp.body)).unwrap_or_default()
}

/// ブラウザ版を起動して、終わるまで待つ。終了コード: 0 = 正常（または動いている画面を開いた）、3 = 接続できない、
/// 4 = ポートを確保できない、5 = デスクトップ版が動いている
pub fn serve(paths: &Paths, opts: ServeOpts) -> i32 {
    let info_file = paths.runtime().join("server.json");
    let mut lock = LocalLock::new(paths.runtime().join("web.lock"), MODE_BROWSER);
    if lock.acquire().is_err() {
        let info = process::read_json(&info_file);
        let url = info.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string();
        let held = process::read_json(&paths.runtime().join("web.lock"));
        if held.get("mode").and_then(|m| m.as_str()).unwrap_or(MODE_BROWSER) == MODE_DESKTOP {
            process::notify("倉入実績集計のデスクトップ版が動いています。ブラウザ版は同時に使えません。デスクトップ版の窓を使うか、閉じてから起動してください。");
            return 5;
        }
        let t0 = Instant::now();
        loop {
            // 本当に前回のツールが動いている。5 秒まで応答を待つ
            if !url.is_empty() && probe(&url, Duration::from_secs(2)).is_some() {
                logsetup::info(LOG, format!("すでに起動しています。開いている画面を表示します: {url}"));
                if opts.open_browser {
                    process::open_browser(&url);
                }
                return 0;
            }
            if t0.elapsed() >= Duration::from_secs(5) {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        let pid = held.get("pid").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
        if process::is_ours(&held) {
            // 前回のツール（番号と起動時刻が合う）が応答しない → 終わらせて起動し直す
            logsetup::warning(LOG, format!("前回のツールが 5 秒たっても応答しません。終わらせてから起動し直します（pid {pid}）"));
            process::kill(pid);
            for _ in 0..20 {
                if !process::pid_alive(pid) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        process::tidy(paths, &format!("応答しない前回のツール pid {pid} の後"));
        if lock.acquire().is_err() {
            process::notify("倉入実績集計は起動中ですが、画面に接続できません。少し待ってからもう一度起動するか、stop.bat で終了してください。");
            return 3;
        }
    }
    let app = WebApp::new(paths.clone(), false);
    let sv = &app.info["server"];
    let first = opts.port.unwrap_or_else(|| sv["port"].as_u64().unwrap_or(8751) as u16);
    let tries: Vec<u16> = if opts.port == Some(0) { vec![0] } else {
        (0..sv["port_retry"].as_u64().unwrap_or(5).max(1) as u16).map(|i| first + i).collect()
    };
    let mut listener = None;
    let mut last_err = String::new();
    for p in &tries {
        match std::net::TcpListener::bind(("127.0.0.1", *p)) {
            Ok(l) => {
                listener = Some(l);
                break;
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let Some(listener) = listener else {
        lock.release();
        process::notify(&format!("画面用のポートを確保できませんでした（{}〜{}）: {last_err}", tries[0], tries[tries.len() - 1]));
        return 4;
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    app.port.store(port, std::sync::atomic::Ordering::Relaxed);
    let url = format!("http://127.0.0.1:{port}/");
    let mut rec = serde_json::Map::new();
    rec.insert("url".into(), json!(url));
    rec.insert("instance".into(), json!(app.instance));
    rec.extend(process::lock_record(MODE_BROWSER));
    let _ = std::fs::write(&info_file, pyjson::dumps_plain(&J::Object(rec)));
    logsetup::info(LOG, format!("画面を開始しました: {url} (pid={}, 版 {})", std::process::id(), logsetup::py_str(&app.info["version"])));

    let rt = match tokio::runtime::Builder::new_multi_thread().worker_threads(4).max_blocking_threads(32).enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            lock.release();
            process::notify(&format!("画面を始められません: {e}"));
            return 4;
        }
    };
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = std::sync::Mutex::new(Some(stop_tx));
    *app.on_shutdown.lock().unwrap() = Some(Box::new(move || {
        if let Some(t) = stop_tx.lock().unwrap().take() {
            let _ = t.send(());
        }
    }));
    app.idle_watch();
    {
        let (app2, url2, ready, open) = (app.clone(), url.clone(), opts.ready, opts.open_browser);
        std::thread::spawn(move || {
            for _ in 0..50 {
                if probe(&url2, Duration::from_millis(500)).is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(r) = ready {
                let _ = r.send(Started { app: app2, url: url2.clone() });
            }
            if open {
                process::open_browser(&url2);
            }
        });
    }
    let router = axum::Router::new().fallback(route).with_state(app.clone());
    let served = rt.block_on(async move {
        listener.set_nonblocking(true)?;
        let l = tokio::net::TcpListener::from_std(listener)?;
        axum::serve(l, router).with_graceful_shutdown(async move {
            let _ = stop_rx.await;
        }).await
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    if let Err(e) = served {
        logsetup::warning(LOG, format!("画面の待ち受けが止まりました: {e}"));
    }
    let _ = std::fs::remove_file(&info_file);
    lock.release();
    let reason = app.shutdown_reason.lock().unwrap().clone();
    logsetup::info(LOG, format!("画面を終了しました（{}）", if reason.is_empty() { "停止" } else { &reason }));
    logsetup::set_stop_reason(match reason.as_str() {
        "user" => "画面の「終了」（stop.bat を含む）",
        "closed" => "画面をすべて閉じた（自動終了）",
        "idle" => "長い時間問い合わせが無い（自動終了）",
        "" => "停止",
        other => other,
    });
    0
}

// ---------------------------------------------------------------- stop.bat
/// デスクトップ版を止める。窓に閉じてもらい、終わらなければ強制終了する（SymNavi・Excel も一緒に止まる）
fn stop_desktop(paths: &Paths, held: &serde_json::Map<String, J>, force_wait: f64) -> i32 {
    let exe = held.get("exe_pid").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
    let me = held.get("pid").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
    let target = if exe != 0 && process::pid_alive(exe) { exe } else { me };
    println!("デスクトップ版に終了を頼みます（窓の pid {target}）…");
    process::ask_close(target);
    let t0 = Instant::now();
    while t0.elapsed().as_secs_f64() < force_wait {
        if !process::pid_alive(me) {
            println!("終了しました。");
            return 0;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("{} 秒たっても終わらないため、強制終了します（pid {target}）。", force_wait as i64);
    process::kill(target);
    if target != me {
        process::kill(me);
    }
    std::thread::sleep(Duration::from_secs(1));
    if process::pid_alive(me) {
        println!("止められませんでした。タスクマネージャーで 倉入実績集計.exe を終了してください。");
        return 1;
    }
    for f in ["server.json", "web.lock"] {
        let _ = std::fs::remove_file(paths.runtime().join(f));
    }
    logsetup::warning(LOG, format!("片付けました。Start.vbs で起動できます（stop.bat: デスクトップ版を強制終了 pid {target}）"));
    println!("終了しました（強制終了）。片付けました。");
    0
}

/// stop.bat から。まず画面に終了を頼み、応答しない・終わらない時は強制終了してロックを片付ける。
/// 終了コード: 0 = 止めた（または動いていなかった）、1 = 止められなかった
pub fn stop_running(paths: &Paths, force_wait: f64) -> i32 {
    let info_file = paths.runtime().join("server.json");
    let lock_file = paths.runtime().join("web.lock");
    let info = process::read_json(&info_file);
    let mut held = process::read_json(&lock_file);
    if held.is_empty() {
        held = info.clone();
    }
    let url = info.get("url").and_then(|u| u.as_str()).unwrap_or("").to_string();
    let pid = held.get("pid").or_else(|| info.get("pid")).and_then(|p| p.as_u64()).unwrap_or(0) as u32;
    let rec = if held.contains_key("pid") { &held } else { &info };
    if !process::is_ours(rec) {
        // 動いていない。番号が残っていても、別のプログラムが同じ番号を使っているだけ（終わらせない）
        let had = lock_file.exists() || info_file.exists();
        let _ = std::fs::remove_file(&info_file);
        let _ = std::fs::remove_file(&lock_file);
        if had {
            logsetup::warning(LOG, format!("片付けました。Start.vbs で起動できます（stop.bat: 残っていた web.lock・server.json。pid {pid}）"));
            println!("倉入実績集計は動いていません。残っていたファイルを片付けました。Start.vbs で起動できます。");
        } else {
            println!("倉入実績集計は動いていません。");
        }
        return 0;
    }
    if held.get("mode").and_then(|m| m.as_str()) == Some(MODE_DESKTOP) {
        return stop_desktop(paths, &held, force_wait);
    }
    let mut asked = false;
    if !url.is_empty() && probe(&url, Duration::from_secs(2)).is_some() {
        let base = url.trim_end_matches('/');
        let page = http_call(base, "GET", "/", &[], b"", Duration::from_secs(3)).map(|(_, b)| String::from_utf8_lossy(&b).to_string()).unwrap_or_default();
        let token = page.split("name=\"app-token\" content=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("").to_string();
        let r = if token.is_empty() { None } else {
            http_call(base, "POST", "/api/shutdown", &[("Content-Type", "application/json"), ("X-Tool-Token", &token)], b"{\"force\": true}", Duration::from_secs(5))
        };
        match r {
            Some((200, _)) => {
                asked = true;
                println!("終了を頼みました。終わるのを待っています…");
            }
            other => println!("画面に終了を頼めませんでした（{}）。", other.map(|(s, _)| format!("HTTP {s}")).unwrap_or_else(|| "応答なし".into())),
        }
    } else {
        println!("画面が応答しません。");
    }
    if asked {
        let t0 = Instant::now();
        while t0.elapsed().as_secs_f64() < force_wait {
            if !process::pid_alive(pid) {
                println!("終了しました。");
                return 0;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        println!("{} 秒たっても終わらないため、強制終了します（pid {pid}）。", force_wait as i64);
    } else {
        println!("強制終了します（pid {pid}）。");
    }
    process::kill(pid);
    std::thread::sleep(Duration::from_secs(1));
    if process::pid_alive(pid) {
        println!("止められませんでした。タスクマネージャーで 倉入実績集計.exe を終了してください。");
        return 1;
    }
    let _ = std::fs::remove_file(&info_file);
    let _ = std::fs::remove_file(&lock_file);
    logsetup::warning(LOG, format!("片付けました。Start.vbs で起動できます（stop.bat: 強制終了 pid {pid}）"));
    println!("終了しました（強制終了）。片付けました。Start.vbs で起動できます。");
    0
}
