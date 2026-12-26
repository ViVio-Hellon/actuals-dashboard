//! ログの置き場所・名前・中身（Python 版 tests/test_logs.py の Logs を 1 件ずつ移したもの）と、
//! パスの設定（tests/test_paths.py の PathsCheck）。
//! ログの係はプロセスに 1 つなので、試験は 1 本ずつ動かす。
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use actuals::app::error::{AppError, Kind};
use actuals::app::logsetup as L;
use actuals::app::paths_check as P;
use actuals::app::settings::Paths;
use chrono::Local;
use serde_json::{json, Map, Value as J};

static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("actuals-log-{n:x}-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn flush() {
    assert!(L::flush(Duration::from_secs(10)));
}

fn today() -> chrono::NaiveDate {
    Local::now().date_naive()
}

fn events(base: &Path) -> Vec<J> {
    let p = base.join(L::TOOL_ID).join(L::event_name(&L::pc_name(), today()));
    std::fs::read_to_string(p).unwrap_or_default().lines().filter(|x| !x.trim().is_empty())
        .map(|x| serde_json::from_str(x).unwrap()).collect()
}

fn text(base: &Path) -> String {
    std::fs::read_to_string(base.join(L::TOOL_ID).join(L::text_name(&L::pc_name(), today()))).unwrap_or_default()
}

fn kind(e: &J) -> &str {
    e["kind"].as_str().unwrap_or("")
}

struct LogEnv {
    _g: MutexGuard<'static, ()>,
    t: Tmp,
    out: PathBuf,
    local: PathBuf,
}

impl LogEnv {
    fn new() -> LogEnv {
        let g = one();
        L::reset_tune();
        let t = Tmp::new();
        let out = t.0.join("share").join("logs");
        let local = t.0.join("local").join("logs");
        L::setup(&out.to_string_lossy(), &local, false, 90, "9.9.9");
        LogEnv { _g: g, t, out, local }
    }
}

impl Drop for LogEnv {
    fn drop(&mut self) {
        L::detach();
        L::reset_tune();
    }
}

const LOG: &str = "actuals.test";

fn f(pairs: &[(&str, J)]) -> Map<String, J> {
    L::fields(pairs)
}

#[test]
fn test_place_and_names() {
    let e = LogEnv::new();
    L::info(LOG, "こんにちは");
    L::operation("画面を開く", Map::new());
    flush();
    let top: Vec<String> = std::fs::read_dir(&e.out).unwrap().flatten().map(|x| x.file_name().to_string_lossy().to_string()).collect();
    assert_eq!(top, vec![L::TOOL_ID.to_string()]);
    let names: Vec<String> = std::fs::read_dir(e.out.join(L::TOOL_ID)).unwrap().flatten()
        .map(|x| x.file_name().to_string_lossy().to_string()).collect();
    let pc = L::pc_name();
    let d = today().format("%Y%m%d");
    assert!(names.contains(&format!("actualsdashboard_{pc}_{d}.log")));
    assert!(names.contains(&format!("actualsdashboard_記録_{pc}_{d}.jsonl")));
    assert!(names.iter().all(|n| n.starts_with("actualsdashboard_")));
    assert!(L::TOOL_ID.chars().all(|c| c.is_ascii_lowercase()));
    assert!(text(&e.out).contains("こんにちは"));
    assert!(!e.local.exists());
}

#[test]
fn test_fallback_when_unreachable_and_not_set() {
    let e = LogEnv::new();
    let bad = e.t.0.join("not_a_folder");
    std::fs::write(&bad, "x").unwrap();
    L::setup(&bad.to_string_lossy(), &e.local, false, 90, "");
    L::warning(LOG, "共有に届かない時の記録");
    flush();
    assert!(text(&e.local).contains("共有に届かない時の記録"));
    assert!(L::status()["problem"].as_str().unwrap().contains("書けません"));
    assert_eq!(L::status()["dir"], json!(e.local.join(L::TOOL_ID).to_string_lossy()));
    L::setup("", &e.local, false, 90, "");
    L::info(LOG, "未設定の時の記録");
    flush();
    assert!(text(&e.local).contains("未設定の時の記録"));
}

#[test]
fn test_start_stop_and_operation() {
    let e = LogEnv::new();
    L::started("画面", f(&[("data_dir", json!("D"))]));
    L::operation("CSV の書き出し", f(&[("kind", json!("month")), ("y", json!(2022)), ("m", json!(6))]));
    L::stopped(0, "画面の「終了」");
    flush();
    let ev = events(&e.out);
    assert_eq!(ev.iter().map(kind).collect::<Vec<_>>(), vec!["起動", "操作", "終了"]);
    assert_eq!((ev[0]["tool"].as_str(), ev[0]["tool_name"].as_str(), ev[0]["version"].as_str(), ev[0]["pc"].as_str()),
               (Some("actualsdashboard"), Some("倉入実績集計"), Some("9.9.9"), Some(L::pc_name().as_str())));
    assert_eq!((ev[1]["action"].as_str(), ev[1]["y"].as_i64()), (Some("CSV の書き出し"), Some(2022)));
    assert_eq!(ev[2]["reason"], json!("画面の「終了」"));
    assert!(ev[2].get("uptime").is_some());
}

#[test]
fn test_start_and_end_are_paired_with_duration() {
    let e = LogEnv::new();
    L::timed("月の集計", L::Timed { fields: f(&[("y", json!(2022))]), ..Default::default() }, |fr| {
        fr.note("rows", json!(987));
        Ok(())
    }).unwrap();
    flush();
    let ev: Vec<J> = events(&e.out).into_iter().filter(|x| kind(x).starts_with("処理")).collect();
    assert_eq!(ev.iter().map(kind).collect::<Vec<_>>(), vec!["処理開始", "処理終了"]);
    assert_eq!((ev[1]["process"].as_str(), ev[1]["result"].as_str(), ev[1]["rows"].as_i64(), ev[1]["level"].as_str()),
               (Some("月の集計"), Some("正常"), Some(987), Some("INFO")));
    assert!(ev[1].get("seconds").is_some());
    assert!(text(&e.out).contains("▶ 月の集計 開始"));
    assert!(text(&e.out).contains("■ 月の集計 終了"));
}

#[test]
fn test_slow_levels() {
    let e = LogEnv::new();
    let got: Vec<&str> = [2.99, 3.0, 9.9, 10.0, 29.0, 30.0, 700.0].iter().map(|s| L::slow_label(*s)).collect();
    assert_eq!(got, vec!["", "3秒以上", "3秒以上", "10秒以上", "10秒以上", "30秒以上", "30秒以上"]);
    L::tune(|t| t.slow_steps = vec![(0.05, "3秒以上")]);
    L::timed("遅い処理", L::Timed::default(), |_| {
        std::thread::sleep(Duration::from_millis(80));
        Ok(())
    }).unwrap();
    L::timed("画面の読み込み", L::Timed { quiet: true, ..Default::default() }, |_| Ok(())).unwrap();
    L::reset_tune();
    flush();
    let ev: Vec<J> = events(&e.out).into_iter().filter(|x| kind(x) == "処理終了").collect();
    assert_eq!(ev.len(), 1);
    assert_eq!((ev[0]["level"].as_str(), ev[0]["slow"].as_str()), (Some("WARNING"), Some("3秒以上")));
}

#[test]
fn test_error_record_has_everything() {
    let e = LogEnv::new();
    L::new_operation_id();
    let r: Result<(), AppError> = L::timed("データ更新", L::Timed::default(), |_| {
        L::info(LOG, "SymNavi を起動しました");
        L::timed("蓄積へ取り込み", L::Timed { files: vec![r"\\srv\share\actuals_history.sqlite3".into()], ..Default::default() }, |_| {
            L::using(r"C:\work\KURAIRE.tsv");
            Err(AppError::internal("ZeroDivisionError", "division by zero"))
        })
    });
    assert_eq!(r.unwrap_err().type_name(), "ZeroDivisionError");
    flush();
    let ev = events(&e.out);
    let err: Vec<&J> = ev.iter().filter(|x| kind(x) == "エラー").collect();
    assert_eq!(err.len(), 1);
    let x = err[0];
    for k in ["at", "tool", "version", "pc", "user", "process", "error_type", "error_message", "traceback", "files", "recent", "ref", "where", "op"] {
        assert!(x.get(k).is_some(), "{k}");
    }
    assert_eq!(x["process"], json!("データ更新 > 蓄積へ取り込み"));
    assert_eq!(x["error_type"], json!("ZeroDivisionError"));
    assert!(x["traceback"].as_str().unwrap().contains("log_cases.rs"));
    let files: Vec<&str> = x["files"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert!(files.contains(&r"C:\work\KURAIRE.tsv"));
    assert!(files.contains(&r"\\srv\share\actuals_history.sqlite3"));
    assert!(x["recent"].as_array().unwrap().iter().any(|r| r.as_str().unwrap().contains("SymNavi を起動しました")));
    assert_eq!(x["level"], json!("ERROR"));
    let ends: Vec<(String, String, String)> = ev.iter().filter(|y| kind(y) == "処理終了")
        .map(|y| (y["process"].as_str().unwrap().into(), y["result"].as_str().unwrap().into(), y["ref"].as_str().unwrap().into())).collect();
    let r = x["ref"].as_str().unwrap().to_string();
    assert_eq!(ends, vec![("蓄積へ取り込み".into(), "エラー".into(), r.clone()), ("データ更新".into(), "エラー".into(), r.clone())]);
    let t = text(&e.out);
    assert!(t.contains(&format!("エラー {r}")));
    assert!(t.contains("実行していた処理: データ更新 > 蓄積へ取り込み"));
    assert!(t.contains("Traceback"));
}

#[test]
fn test_expected_rejection_is_warning() {
    let e = LogEnv::new();
    let r: Result<(), AppError> = L::timed("条件表の保存", L::Timed::default(), |_| Err(AppError::new(Kind::UserError, "入力に誤りがあります")));
    assert!(r.is_err());
    flush();
    let ev = events(&e.out);
    assert!(!ev.iter().any(|x| kind(x) == "エラー"));
    let end = ev.iter().find(|x| kind(x) == "処理終了").unwrap();
    assert_eq!((end["result"].as_str(), end["level"].as_str()), (Some("中断"), Some("WARNING")));
}

#[test]
fn test_read_save_and_warning() {
    let e = LogEnv::new();
    L::loaded("集計に使うロット", r"\\srv\share\actuals_history.sqlite3", Some(987), 0.12, Map::new());
    L::saved("CSV（月の集計）", r"C:\out\月集計.csv", Some(34), 0.01, Map::new());
    L::warning(LOG, "古いロックを外します（続けます）");
    flush();
    let ev = events(&e.out);
    let got: Vec<(&str, Option<i64>)> = ev.iter().map(|x| (kind(x), x.get("count").and_then(|c| c.as_i64()))).collect();
    assert_eq!(got, vec![("読込", Some(987)), ("保存", Some(34)), ("警告", None)]);
    assert_eq!(ev[0]["target"], json!(r"\\srv\share\actuals_history.sqlite3"));
}

#[test]
fn test_password_never_written() {
    let e = LogEnv::new();
    L::secret("Pw-Secret-123");
    L::info(LOG, "cmd -u ID,Pw-Secret-123,SRV");
    L::record_error(&AppError::internal("RuntimeError", "login failed for Pw-Secret-123"), "");
    flush();
    let both = text(&e.out) + &serde_json::to_string(&events(&e.out)).unwrap();
    assert!(!both.contains("Pw-Secret-123"));
    assert!(both.contains("****"));
}

#[test]
fn test_long_running_is_reported_while_running() {
    let e = LogEnv::new();
    L::tune(|t| {
        t.long_first = 0.2;
        t.watch_interval = Duration::from_millis(50);
    });
    L::timed("SymNavi で RNE を実行して取り出す", L::Timed::default(), |_| {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < Duration::from_secs(7) {
            std::thread::sleep(Duration::from_millis(100));
            flush();
            if events(&e.out).iter().any(|x| kind(x) == "長引き") {
                break;
            }
        }
        Ok(())
    }).unwrap();
    L::reset_tune();
    let ev: Vec<J> = events(&e.out).into_iter().filter(|x| kind(x) == "長引き").collect();
    assert!(!ev.is_empty());
    assert_eq!((ev[0]["process"].as_str(), ev[0]["level"].as_str()), (Some("SymNavi で RNE を実行して取り出す"), Some("WARNING")));
}

#[test]
fn test_cleanup_only_own_old_files() {
    let e = LogEnv::new();
    L::detach();
    let pc = L::pc_name();
    let old = (today() - chrono::Duration::days(40)).format("%Y%m%d").to_string();
    let new = today().format("%Y%m%d").to_string();
    let files: Vec<(String, bool)> = vec![
        (format!("actualsdashboard/actualsdashboard_{pc}_{old}.log"), false),
        (format!("actualsdashboard/actualsdashboard_記録_{pc}_{old}.jsonl"), false),
        (format!("actuals-dashboard/actuals-dashboard_{pc}_{old}.log"), false),
        (format!("actualsdashboard/actualsdashboard_{pc}_{new}.log"), true),
        (format!("actuals-dashboard/actuals-dashboard_{pc}_{new}.log"), true),
        (format!("actualsdashboard/actualsdashboard_OTHER-PC_{old}.log"), true),
        (format!("nippou/nippou_動作記録_{pc}.log"), true),
        (format!("nippou/nippou_出来事_2020-01-01_{pc}.jsonl"), true),
        (format!("記録_{pc}_{old}.jsonl"), true),
    ];
    let past = std::time::SystemTime::now() - Duration::from_secs(50 * 86400);
    for (rel, _) in &files {
        let p = e.out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "x").unwrap();
        std::fs::File::options().write(true).open(&p).unwrap().set_modified(past).unwrap();
    }
    L::setup(&e.out.to_string_lossy(), &e.local, false, 30, "");
    L::info(LOG, "書く");
    flush();
    for (rel, keep) in &files {
        assert_eq!(e.out.join(rel).exists(), *keep, "{rel}");
    }
    let legacy_new = std::fs::read_to_string(e.out.join(format!("actuals-dashboard/actuals-dashboard_{pc}_{new}.log"))).unwrap();
    assert!(!legacy_new.contains("書く"));
    assert_eq!(L::status()["legacy"], json!([e.out.join("actuals-dashboard").to_string_lossy()]));
}

// ================================================================ PathsCheck
struct PathEnv {
    _g: MutexGuard<'static, ()>,
    t: Tmp,
    paths: Paths,
}

impl PathEnv {
    fn new() -> PathEnv {
        let g = one();
        let t = Tmp::new();
        std::env::set_var("RNE_CONVERTER_HOME", t.0.join("rnehome"));
        std::env::set_var("ACTUALS_TOOL_CONFIG", "{DATA}/config");
        let paths = Paths::new(t.0.join("home"));
        PathEnv { _g: g, t, paths }
    }
}

impl Drop for PathEnv {
    fn drop(&mut self) {
        std::env::remove_var("RNE_CONVERTER_HOME");
        std::env::remove_var("ACTUALS_TOOL_CONFIG");
    }
}

fn vals(pairs: &[(&str, String)]) -> Map<String, J> {
    pairs.iter().map(|(k, v)| (k.to_string(), json!(v))).collect()
}

fn state(j: &J) -> &str {
    j["state"].as_str().unwrap()
}

#[test]
fn test_list_dir() {
    let e = PathEnv::new();
    let d = &e.t.0;
    std::fs::create_dir(d.join("a")).unwrap();
    std::fs::write(d.join("b.sqlite3"), "x").unwrap();
    std::fs::write(d.join("c.txt"), "x").unwrap();
    let r = P::list_dir(&d.to_string_lossy(), &[".sqlite3".into()]).unwrap();
    assert_eq!(r["dirs"][0], json!("a"));
    assert_eq!(r["files"], json!(["b.sqlite3"]));
    assert_eq!(P::list_dir(&d.join("b.sqlite3").to_string_lossy(), &[]).unwrap()["path"], json!(d.to_string_lossy()));
    assert_eq!(P::list_dir(&d.join("nothing").to_string_lossy(), &[]).unwrap_err().kind, Kind::PathInputError);
}

#[test]
fn test_shared_and_folders() {
    let e = PathEnv::new();
    assert_eq!(state(&P::check_shared("", &e.paths)), "warn");
    assert_eq!(state(&P::check_shared(&e.t.0.join("share").to_string_lossy(), &e.paths)), "ok");
    assert!(e.t.0.join("share").is_dir());
    assert_eq!(state(&P::check_all(&vals(&[("export_dir", "{DATA}/export".into())]), &e.paths)["export_dir"]), "ok");
}

#[test]
fn test_rne_file() {
    let e = PathEnv::new();
    assert_eq!(state(&P::check_rne("", &e.paths)), "missing");
    let rne = e.t.0.join("梱包実績(当月_倉入れ日付順).RNE");
    assert_eq!(state(&P::check_rne(&rne.to_string_lossy(), &e.paths)), "missing");
    std::fs::write(&rne, "x").unwrap();
    assert_eq!(state(&P::check_rne(&rne.to_string_lossy(), &e.paths)), "ok");
}

#[test]
fn test_check_all() {
    let e = PathEnv::new();
    let exe = e.t.0.join("SymNavi.exe");
    std::fs::write(&exe, "x").unwrap();
    let res = P::check_all(&vals(&[("symnavi_exe", exe.to_string_lossy().into()), ("symnavi_server", "NlmFaNgyNavd".into()),
                                   ("work_dir", "{DATA}/work".into()), ("cscript_path", e.t.0.join("no.exe").to_string_lossy().into())]), &e.paths);
    assert_eq!(state(&res["symnavi_exe"]), "ok");
    assert_eq!(state(&res["symnavi_server"]), "ok");
    assert_eq!(state(&res["work_dir"]), "ok");
    assert_eq!(state(&res["cscript_path"]), "warn");
    assert_eq!(state(&res["credentials"]), "missing");
    assert_eq!(state(&P::check_all(&vals(&[("symnavi_server", "X".into())]), &e.paths)["symnavi_server"]), "warn");
}

#[test]
fn test_log_output_path() {
    let e = PathEnv::new();
    let empty = P::check_log("", &e.paths);
    assert_eq!(state(&empty), "ok");
    assert_eq!(empty["folder"], json!(e.paths.logs().join("actualsdashboard").to_string_lossy()));
    assert_eq!(state(&P::check_log("logs", &e.paths)), "missing");
    let share = e.t.0.join("share").join("logs");
    let r = P::check_log(&share.to_string_lossy(), &e.paths);
    assert_eq!((state(&r), r["folder"].as_str().unwrap()), ("ok", share.join("actualsdashboard").to_string_lossy().as_ref()));
    assert!(r["message"].as_str().unwrap().contains("actualsdashboard_記録_"));
    assert!(share.join("actualsdashboard").is_dir());
    let bad = e.t.0.join("file");
    std::fs::write(&bad, "x").unwrap();
    let r = P::check_log(&bad.to_string_lossy(), &e.paths);
    assert_ne!(state(&r), "ok");
    assert!(r["message"].as_str().unwrap().contains("この PC の"));
    assert_eq!(state(&P::check_all(&Map::new(), &e.paths)["log_dir"]), "ok");
}

#[test]
fn test_work_dir_not_in_localappdata() {
    let e = PathEnv::new();
    let old = std::env::var("LOCALAPPDATA").ok();
    std::env::set_var("LOCALAPPDATA", e.t.0.join("AppData"));
    let st = state(&P::check_work(&e.t.0.join("AppData").join("w").to_string_lossy(), &e.paths)).to_string();
    match old {
        Some(v) => std::env::set_var("LOCALAPPDATA", v),
        None => std::env::remove_var("LOCALAPPDATA"),
    }
    assert_eq!(st, "missing");
}

#[test]
fn test_credentials_fallback_to_rneconverter() {
    use actuals::app::credentials as CR;
    let e = PathEnv::new();
    assert_eq!(CR::status(&e.paths)["ready"], json!(false));
    let d = e.t.0.join("rnehome").join("config");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("credentials.json"), r#"{"id": "rc", "pass": "p"}"#).unwrap();
    let st = CR::status(&e.paths);
    assert_eq!((st["ready"].as_bool(), st["id"].as_str()), (Some(true), Some("rc")));
    assert!(st["source"].as_str().unwrap().contains("RNEConverter"));
    CR::save(&e.paths, "own", "p2").unwrap();
    assert_eq!(CR::status(&e.paths)["id"], json!("own"));
}

/// Python 版 test_logs.py の test_import_and_export_are_logged
#[test]
fn test_import_and_export_are_logged() {
    let e = LogEnv::new();
    std::env::set_var("ACTUALS_TOOL_CONFIG", "{DATA}/config");
    let home = e.t.0.join("home");
    std::fs::create_dir_all(home.join("config")).unwrap();
    std::fs::write(home.join("config").join("settings.json"),
                   json!({"shared_dir": e.t.0.join("share2").to_string_lossy(), "export_dir": e.t.0.join("out").to_string_lossy()}).to_string()).unwrap();
    let svc = actuals::app::service::Service::new(Paths::new(&home));
    let g: J = serde_json::from_str(&std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/golden_202206.json")).unwrap()).unwrap();
    let header: Vec<String> = g["header"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect();
    let rows: Vec<actuals::core::engine::Raw> = g["rows"].as_array().unwrap()[..30].iter().map(|r| {
        r.as_object().unwrap().iter().map(|(k, v)| (k.clone(), actuals::core::value::Value::Text(if v.is_null() { String::new() } else { L::py_str(v) }))).collect()
    }).collect();
    svc.import_rows(&header, &rows, "paste", "試験").unwrap();
    let st = svc.state().unwrap();
    let (y, m) = (st["default"]["year"].as_i64().unwrap() as i32, st["default"]["month"].as_i64().unwrap() as i32);
    svc.month(y, m, "genba", actuals::app::service::Sel::All).unwrap();
    svc.export("month", y, m, "genba", actuals::app::service::Sel::All, 0).unwrap();
    flush();
    let ev = events(&e.out);
    let kinds: Vec<(String, String)> = ev.iter().map(|x| (kind(x).to_string(), x.get("process").or_else(|| x.get("what")).and_then(|v| v.as_str()).unwrap_or("").to_string())).collect();
    assert!(kinds.contains(&("処理開始".into(), "蓄積へ取り込み".into())), "{kinds:?}");
    assert!(kinds.contains(&("処理終了".into(), "蓄積へ取り込み".into())), "{kinds:?}");
    let saved: Vec<&J> = ev.iter().filter(|x| kind(x) == "保存").collect();
    assert!(saved.iter().any(|x| x["what"] == json!("蓄積した実績") && x["count"] == json!(30)), "{saved:?}");
    assert!(saved.iter().any(|x| x["what"] == json!("CSV（月の集計）") && x["count"].as_i64().unwrap_or(0) > 0), "{saved:?}");
    assert!(ev.iter().any(|x| kind(x) == "読込" && x["what"].as_str().unwrap_or("").starts_with("集計に使うロット") && x["count"] == json!(30)));
}
