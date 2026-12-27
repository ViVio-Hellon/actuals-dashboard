//! 起動の入口（Python 版 actuals/main.py と bridge.py を移したもの）。1 つの exe のモードを分ける。
//!
//! ```text
//! 倉入実績集計.exe                         デスクトップ版（窓。ポートを使わない）             … Start.vbs
//! 倉入実績集計.exe --browser               ブラウザ版（予備。127.0.0.1 で待ち受けてブラウザで開く） … start.bat
//! 倉入実績集計.exe --browser --no-browser  ブラウザ版の待ち受けだけ（ブラウザは開かない）
//! 倉入実績集計.exe --stop                  動いている画面（どちらの版でも）を終了               … stop.bat
//! 倉入実績集計.exe --import-workbook <旧ブック.xlsm> [--with-conditions]
//!                                          旧ブックの DATA・修正シート（・設定シート）を取り込む（移行用）
//! ```
//! デスクトップ版の窓（Tauri）は src-tauri が持つ。ここはそれ以外の、窓に依らない部分。
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{json, Map, Value as J};

use crate::app::logsetup;
use crate::app::pyjson;
use crate::app::settings::{app_info, Paths, Settings};
use crate::web::process::{self, LocalLock, MODE_DESKTOP};
use crate::web::{self, WebApp};

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    Desktop,
    Browser { open_browser: bool, port: Option<u16> },
    Stop,
    /// --stop --force（処理中でも中断して止める）
    ForceStop,
    /// --status（--text なら人が読む 1 行の文）
    Status { text: bool },
    ImportWorkbook { path: String, with_conditions: bool },
    /// 旧ツールで集計したブックと突き合わせる（並行運用の確認）
    CompareVba { path: String },
    /// 受領ブックから照合用の正解データを作る
    MakeGolden { src: String, dst: String },
    Help,
}

pub const USAGE: &str = "使い方:
  倉入実績集計.exe                          デスクトップ版（窓）を開く
  倉入実績集計.exe --browser                ブラウザ版を開く（予備）
  倉入実績集計.exe --browser --no-browser   ブラウザ版の待ち受けだけ起動
  倉入実績集計.exe --stop                   動いている画面を終了（stop.bat）。処理中・未保存なら止めない（終了コード 3）
  倉入実績集計.exe --stop --force           処理中でも中断して止める
  倉入実績集計.exe --status [--text]        動いているか（0 = 使える / 2 = 準備中 / 1 = 動いていない）
  倉入実績集計.exe [--browser] --launcher-protocol 1
                                            ランチャーから起動（連携契約 v1。起動の知らせを標準出力に書く）
  倉入実績集計.exe --import-workbook <旧ブック.xlsm> [--with-conditions]
                                            旧ブックの DATA・修正シート（・設定シート）を取り込む（移行用）
  倉入実績集計.exe --compare-vba <旧ツールで集計したブック.xlsm>
                                            旧ツールの判定・月集計と突き合わせる（並行運用の確認。差があれば終了コード 1）
  倉入実績集計.exe --make-golden <受領ブック.xlsm> <出力.json>
                                            照合用の正解データを作る";

/// exe の引数を読む。`--launcher-protocol 1` を取り除いてランチャー管理下の印を付け、残りを parse_args で読む
pub fn parse_command(args: &[String]) -> Result<Cmd, String> {
    let (rest, launcher) = crate::control::split_launcher_args(args)?;
    crate::control::set_launcher(launcher);
    let cmd = parse_args(&rest)?;
    if launcher && !matches!(cmd, Cmd::Desktop | Cmd::Browser { .. }) {
        return Err("--launcher-protocol はデスクトップ版・ブラウザ版の起動にだけ付けます".into());
    }
    Ok(cmd)
}

/// 引数を読む。誤りは理由の文
pub fn parse_args(args: &[String]) -> Result<Cmd, String> {
    let (mut browser, mut no_browser, mut stop, mut with_conditions) = (false, false, false, false);
    let (mut status, mut text, mut force) = (false, false, false);
    let mut port: Option<u16> = None;
    let mut workbook: Option<String> = None;
    let mut compare: Option<String> = None;
    let mut golden: Option<(String, String)> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (key, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        let mut value = |name: &str| -> Result<String, String> {
            inline.clone().or_else(|| it.next().cloned()).ok_or_else(|| format!("{name} の後に値がありません"))
        };
        match key.as_str() {
            "--browser" => browser = true,
            "--no-browser" => no_browser = true,
            "--stop" => stop = true,
            "--force" => force = true,
            "--status" => status = true,
            "--text" => text = true,
            "--with-conditions" => with_conditions = true,
            "--port" => {
                let v = value("--port")?;
                port = Some(v.trim().parse().map_err(|_| format!("--port の値が不正です: {v}"))?);
            }
            "--import-workbook" => workbook = Some(value("--import-workbook")?),
            "--compare-vba" => compare = Some(value("--compare-vba")?),
            "--make-golden" => {
                let src = value("--make-golden")?;
                let dst = it.next().cloned().ok_or_else(|| "--make-golden の後に 出力.json がありません".to_string())?;
                golden = Some((src, dst));
            }
            "-h" | "--help" | "/?" => return Ok(Cmd::Help),
            other => return Err(format!("知らない指定です: {other}")),
        }
    }
    if (force && !stop) || (text && !status) {
        return Err(format!("{} は {} と一緒に使います", if force { "--force" } else { "--text" }, if force { "--stop" } else { "--status" }));
    }
    if status {
        return Ok(Cmd::Status { text });
    }
    if stop {
        return Ok(if force { Cmd::ForceStop } else { Cmd::Stop });
    }
    if let Some(path) = workbook {
        return Ok(Cmd::ImportWorkbook { path, with_conditions });
    }
    if let Some(path) = compare {
        return Ok(Cmd::CompareVba { path });
    }
    if let Some((src, dst)) = golden {
        return Ok(Cmd::MakeGolden { src, dst });
    }
    // --no-browser / --port はブラウザ版の指定（Python 版 start_app.py の引数のまま使えるように）
    if browser || no_browser || port.is_some() {
        return Ok(Cmd::Browser { open_browser: !no_browser, port });
    }
    Ok(Cmd::Desktop)
}

fn setup_logs(paths: &Paths, console: bool) {
    let s = Settings::new(paths).resolved();
    let keep = s.get("log_keep_days").and_then(|v| v.as_i64()).filter(|d| *d != 0).unwrap_or(90);
    logsetup::setup(s.get("log_dir").and_then(|v| v.as_str()).unwrap_or(""), &paths.logs(), console, keep,
                    &logsetup::py_str(&app_info()["version"]));
}

/// デスクトップ版以外のモード（Python 版 main.py の main）。戻り値は終了コード
pub fn run(cmd: &Cmd, argv: &[String], console: bool) -> i32 {
    match cmd {
        Cmd::Help => {
            crate::control::out_line(USAGE);
            return 0;
        }
        // 状態確認はログに書かない（ランチャーが何度も聞く）。10 秒以内に答える
        Cmd::Status { text } => {
            let (line, rc) = crate::control::status(&Paths::default_paths(), *text);
            crate::control::out_line(&line);
            return rc;
        }
        // 照合の道具（ログは書かない。Python 版 tools/*.py と同じ）
        Cmd::CompareVba { path } => {
            return match crate::tools::compare_vba(std::path::Path::new(path), &mut std::io::stdout()) {
                Ok(rc) => rc,
                Err(e) => {
                    crate::control::err_line(&format!("{}: {}", e.type_name(), e.message));
                    2
                }
            };
        }
        Cmd::MakeGolden { src, dst } => {
            return match crate::tools::make_golden(std::path::Path::new(src), std::path::Path::new(dst)) {
                Ok(line) => {
                    crate::control::out_line(&line);
                    0
                }
                Err(e) => {
                    crate::control::err_line(&format!("{}: {}", e.type_name(), e.message));
                    2
                }
            };
        }
        _ => {}
    }
    let paths = Paths::default_paths();
    setup_logs(&paths, console);
    let mode = match cmd {
        Cmd::Stop => "stop",
        Cmd::ForceStop => "stop-force",
        Cmd::ImportWorkbook { .. } => "import-workbook",
        _ => "画面",
    };
    logsetup::started(mode, logsetup::fields(&[("data_dir", json!(paths.base.to_string_lossy())), ("log_dir", logsetup::status()["wanted"].clone()),
                                                ("argv", json!(argv.join(" ")))]));
    let rc = match cmd {
        Cmd::Stop | Cmd::ForceStop => {
            let force = *cmd == Cmd::ForceStop;
            let mut out = (String::new(), 1);
            let _ = logsetup::timed(if force { "--stop --force（強制終了）" } else { "--stop（動いている画面の終了）" }, Default::default(), |_| {
                out = crate::control::stop(&paths, force, &Default::default());
                Ok(())
            });
            logsetup::info("actuals.control", format!("--stop の答え: {}（終了コード {}）", out.0, out.1));
            crate::control::out_line(&out.0);
            out.1
        }
        Cmd::ImportWorkbook { path, with_conditions } => {
            let svc = crate::app::service::Service::new(paths.clone());
            match logsetup::timed("旧ブックからの移行", logsetup::Timed { files: vec![path.clone()], ..Default::default() },
                                  |_| svc.import_workbook(path, *with_conditions)) {
                Ok(res) => {
                    crate::control::out_line(&pyjson::dumps_indent(&res, 1));
                    0
                }
                Err(e) => {
                    let r = logsetup::record_error(&e, &format!("起動（{mode}）"));
                    crate::control::err_line(&format!("{}（{r}）", e.message));
                    logsetup::set_stop_reason(&format!("{}: {}", e.type_name(), e.message));
                    1
                }
            }
        }
        Cmd::Browser { open_browser, port } => {
            let open = *open_browser && !crate::control::launcher(); // ランチャー管理下ではランチャーが開く
            web::serve::serve(&paths, web::serve::ServeOpts { open_browser: open, port: *port, ready: None })
        }
        _ => 0,
    };
    logsetup::stopped(rc, "");
    rc
}

// ---------------------------------------------------------------- デスクトップ版（Python 版 bridge.py の serve）
/// 起動できない理由（窓に出す）
#[derive(Debug, Clone)]
pub struct Fatal {
    pub message: String,
    pub hint: String,
    pub log_dir: String,
    /// 終了コード（5 = ブラウザ版が動いている）
    pub rc: i32,
}

/// 動いているデスクトップ版の中身（画面の要求に答える）。窓を閉じたら finish を呼ぶ
pub struct Desktop {
    pub app: Arc<WebApp>,
    lock: LocalLock,
    info_file: PathBuf,
    finished: bool,
}

/// デスクトップ版を始める。ブラウザ版と同じ web.lock を取り合い、取れなければ理由を返す
pub fn desktop_start() -> Result<Desktop, Fatal> {
    let paths = Paths::default_paths();
    setup_logs(&paths, false);
    logsetup::started("デスクトップ版", logsetup::fields(&[("data_dir", json!(paths.base.to_string_lossy())), ("log_dir", logsetup::status()["wanted"].clone()),
                                                          ("exe_pid", json!(std::process::id().to_string()))]));
    let mut lock = LocalLock::new(paths.runtime().join("web.lock"), MODE_DESKTOP);
    if lock.acquire().is_err() {
        let held = process::read_json(&paths.runtime().join("web.lock"));
        let who = process::mode_label(held.get("mode").and_then(|m| m.as_str()).unwrap_or("browser"));
        let message = if who != "デスクトップ版" {
            format!("倉入実績集計の{who}が動いています。デスクトップ版とブラウザ版は同時に使えません。")
        } else {
            "倉入実績集計のデスクトップ版がもう動いています。".to_string()
        };
        logsetup::warning("actuals.bridge", format!("起動しません: {message}（{}）", logsetup::py_str(&J::Object(held.clone()))));
        logsetup::set_stop_reason(&format!("{who}が動いていたため起動しない"));
        let f = Fatal {
            message,
            hint: format!("{who}の画面を使うか、閉じてから（止まらない時は stop.bat）デスクトップ版を開いてください。"),
            log_dir: logsetup::active_dir(),
            rc: 5,
        };
        if who != "デスクトップ版" {
            crate::control::emit_error(MODE_DESKTOP, "already_running_other_mode", &f.message);
        } else {
            let pid = held.get("pid").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
            crate::control::emit("ready", MODE_DESKTOP, pid, json!({"reused": true}));
        }
        logsetup::stopped(5, "");
        return Err(f);
    }
    let app = WebApp::new(paths.clone(), true);
    let info_file = paths.runtime().join("server.json");
    let mut rec = Map::new();
    rec.insert("url".into(), json!(""));
    rec.insert("instance".into(), json!(app.instance));
    rec.extend(process::lock_record(MODE_DESKTOP));
    let _ = std::fs::write(&info_file, pyjson::dumps_plain(&J::Object(rec)));
    app.begin_control();
    logsetup::info("actuals.bridge", "外枠からの要求を受け付けます（ポートは使いません）");
    Ok(Desktop { app, lock, info_file, finished: false })
}

/// デスクトップ版を窓を作る前に確かめる（ランチャー管理下のとき）。Some(終了コード) なら窓を作らずに終わる
pub fn desktop_precheck() -> Option<i32> {
    if !crate::control::launcher() {
        return None;
    }
    let paths = Paths::default_paths();
    let s = crate::control::wait_ready(&paths, std::time::Duration::from_secs(10));
    match (s.state.as_str(), s.mode.as_deref()) {
        ("stopped", _) => None,
        (_, Some(MODE_DESKTOP)) => {
            crate::control::emit("ready", MODE_DESKTOP, s.pid.unwrap_or(0), json!({"reused": true}));
            Some(0)
        }
        _ => {
            crate::control::emit_error(MODE_DESKTOP, "already_running_other_mode",
                                       "倉入実績集計のブラウザ版が動いています。デスクトップ版とブラウザ版は同時に使えません。");
            Some(5)
        }
    }
}

impl Desktop {
    /// 画面からの要求 1 件（WebView の独自の宛先で受けたもの）
    pub fn handle(&self, req: web::Req) -> web::Resp {
        web::handle(&self.app, req)
    }

    /// 窓を閉じた・画面の「終了」の後。データ更新の実行中なら中断する（SymNavi・Excel を残さない）
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if self.app.service.rne.running() {
            self.app.service.rne.cancel();
        }
        let _ = std::fs::remove_file(&self.info_file);
        self.lock.release();
        self.app.finish_control();
        let reason = self.app.shutdown_reason.lock().unwrap().clone();
        logsetup::set_stop_reason(match reason.as_str() {
            "user" => "画面の「終了」",
            "stop" => "--stop（stop.bat・ランチャー）",
            "force" => "--stop --force（強制）",
            "" => "窓を閉じた",
            other => other,
        });
        logsetup::stopped(0, "");
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.finish();
    }
}
