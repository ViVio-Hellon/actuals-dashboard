//! パスの設定（設定画面の「パスの設定」。Python 版 paths_check.py の移植）。
//!
//! - list_dir  … 「選ぶ…」のフォルダ一覧（ブラウザはフルパスを渡せないので、サーバが中を見せる）
//! - check_all … 保存する前に、入れたパスで使えるかを確かめる（ある・書ける・中身が合っている）
//! - open_path … エクスプローラーで開く（Windows のみ）
//! 共有フォルダが応答しなくても画面を止めないよう、ファイルに触る所はすべて時間を区切る。
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Local};
use serde_json::{json, Map, Value as J};

use super::credentials;
use super::error::{AppError, Kind, Result};
use super::logsetup;
use super::settings::{expand, is_full_path, Paths};
use super::sharedfile::within;

pub const NET_TIMEOUT: f64 = 5.0;

enum Try<T> {
    Done(T),
    Timeout,
}

fn try_<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Try<T> {
    match within(f, Duration::from_secs_f64(NET_TIMEOUT)) {
        Ok(v) => Try::Done(v),
        Err(_) => Try::Timeout,
    }
}

fn is_dir(p: &Path) -> Try<bool> {
    let p = p.to_path_buf();
    try_(move || p.is_dir())
}

fn is_file(p: &Path) -> Try<bool> {
    let p = p.to_path_buf();
    try_(move || p.is_file())
}

fn strip_q(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}

/// サブフォルダと、指定した拡張子のファイル。空ならドライブ一覧（Windows）
pub fn list_dir(path_text: &str, exts: &[String]) -> Result<J> {
    let mut text = strip_q(path_text);
    if text.is_empty() {
        if cfg!(windows) {
            let drives: Vec<String> = (b'A'..=b'Z').map(|c| format!("{}:\\", c as char)).filter(|d| Path::new(d).exists()).collect();
            return Ok(json!({"path": "", "parent": null, "dirs": drives, "files": []}));
        }
        text = "/".into();
    }
    let mut p = PathBuf::from(&text);
    let has_suffix = p.extension().is_some();
    if p.is_file() || (has_suffix && !matches!(is_dir(&p), Try::Done(true))) {
        p = p.parent().map(|x| x.to_path_buf()).unwrap_or(p);
    }
    match is_dir(&p) {
        Try::Timeout => return Err(AppError::new(Kind::PathInputError, format!("フォルダの応答がありません（{NET_TIMEOUT:.0} 秒）: {}", p.display()))),
        Try::Done(false) => return Err(AppError::new(Kind::PathInputError, format!("フォルダがありません: {}", p.display()))),
        Try::Done(true) => {}
    }
    let pp = p.clone();
    let exts: Vec<String> = exts.iter().map(|e| e.to_lowercase()).collect();
    let scan = move || -> std::io::Result<(Vec<String>, Vec<String>)> {
        let mut kids: Vec<(String, PathBuf)> = std::fs::read_dir(&pp)?
            .flatten()
            .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
            .collect();
        kids.sort_by_key(|(n, _)| n.to_lowercase());
        let (mut dirs, mut files) = (Vec::new(), Vec::new());
        for (name, path) in kids {
            if path.is_dir() {
                if !name.starts_with('.') {
                    dirs.push(name);
                }
            } else {
                let suf = path.extension().map(|s| format!(".{}", s.to_string_lossy().to_lowercase())).unwrap_or_default();
                if exts.is_empty() || exts.contains(&suf) {
                    files.push(name);
                }
            }
        }
        Ok((dirs, files))
    };
    let (dirs, files) = match within(scan, Duration::from_secs_f64(NET_TIMEOUT * 2.0)) {
        Err(_) => return Err(AppError::new(Kind::PathInputError, format!("フォルダの一覧に時間がかかっています: {}", p.display()))),
        Ok(Err(e)) => return Err(AppError::new(Kind::PathInputError, format!("フォルダを開けません: {}（{e}）", p.display()))),
        Ok(Ok(x)) => x,
    };
    let parent: J = match p.parent() {
        Some(q) if q != p && !q.as_os_str().is_empty() => json!(q.to_string_lossy()),
        _ => if cfg!(windows) { json!("") } else { J::Null },
    };
    Ok(json!({"path": p.to_string_lossy(), "parent": parent,
              "dirs": dirs.into_iter().take(500).collect::<Vec<_>>(), "files": files.into_iter().take(500).collect::<Vec<_>>()}))
}

/// エクスプローラーで開く（フォルダならその中、ファイルならその親）
pub fn open_path(path_text: &str) -> bool {
    let p = PathBuf::from(strip_q(path_text));
    if !cfg!(windows) {
        return false;
    }
    let target = if matches!(is_dir(&p), Try::Done(true)) { p } else { p.parent().map(|x| x.to_path_buf()).unwrap_or(p) };
    if !target.exists() {
        return false;
    }
    std::process::Command::new("explorer.exe").arg(&target).spawn().is_ok()
}

// ---------- 確かめる ----------
fn item(state: &str, message: impl Into<String>) -> J {
    json!({"state": state, "message": message.into()})
}

fn writable(d: &Path, create: bool) -> J {
    match is_dir(d) {
        Try::Timeout => return item("timeout", format!("応答がありません（{NET_TIMEOUT:.0} 秒）。ネットワークか場所を確認してください。")),
        Try::Done(false) => {
            if !create {
                return item("missing", "フォルダがありません。");
            }
            let dd = d.to_path_buf();
            if !matches!(try_(move || std::fs::create_dir_all(dd).is_ok()), Try::Done(true)) {
                return item("missing", "フォルダがなく、作ることもできません。");
            }
        }
        Try::Done(true) => {}
    }
    let probe = d.join(format!(".write_test_{:08x}", rand::random::<u32>()));
    match try_(move || std::fs::write(&probe, "x").and_then(|_| std::fs::remove_file(&probe)).is_ok()) {
        Try::Timeout => item("timeout", "書き込みの応答がありません。"),
        Try::Done(false) => item("readonly", "フォルダはありますが、書き込めません（権限を確認してください）。"),
        Try::Done(true) => item("ok", "使えます（書き込めます）。"),
    }
}

fn mtime(p: &Path) -> String {
    let pp = p.to_path_buf();
    match try_(move || std::fs::metadata(pp).and_then(|m| m.modified()).ok()) {
        Try::Done(Some(t)) => DateTime::<Local>::from(t).format("%Y-%m-%d %H:%M").to_string(),
        _ => String::new(),
    }
}

pub fn check_shared(value: &str, paths: &Paths) -> J {
    if value.trim().is_empty() {
        let d = paths.base.join("shared");
        return item("warn", format!("未設定です。条件表・手動訂正・蓄積した実績は、この PC の中（{}）だけに保存されます。全 PC 共通にするには、共有フォルダを指定してください。", d.display()));
    }
    let d = PathBuf::from(expand(value, paths));
    let mut r = writable(&d, true);
    if r["state"] == "ok" {
        let mut found = Vec::new();
        for (name, label) in [("actuals_master.sqlite3", "条件表・手動訂正"), ("actuals_history.sqlite3", "蓄積した実績")] {
            let f = d.join(name);
            if matches!(is_file(&f), Try::Done(true)) {
                found.push(format!("{label}（{} 更新）", mtime(&f)));
            }
        }
        r["message"] = json!(if found.is_empty() {
            "使えます。まだ何もありません（最初の保存・取り込みで作られます）。".to_string()
        } else {
            format!("使えます。あるもの: {}", found.join("、"))
        });
    }
    r
}

pub fn check_rne(value: &str, paths: &Paths) -> J {
    if value.trim().is_empty() {
        return item("missing", "未設定です。「選ぶ…」で 梱包実績(当月_倉入れ日付順).RNE を選んでください。");
    }
    let p = PathBuf::from(expand(value, paths));
    match is_file(&p) {
        Try::Timeout => item("timeout", format!("応答がありません（{NET_TIMEOUT:.0} 秒）。")),
        Try::Done(false) => item("missing", "ファイルがありません。"),
        Try::Done(true) => {
            let ext = p.extension().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ext != "rne" {
                item("warn", "拡張子が .RNE ではありません。SymNavi の問い合わせファイルか確認してください。")
            } else {
                item("ok", format!("あります（{} 更新）。", mtime(&p)))
            }
        }
    }
}

pub fn check_exe(value: &str, paths: &Paths, missing_state: &str, what: &str) -> J {
    if value.trim().is_empty() {
        return item(missing_state, "未設定です。");
    }
    let p = PathBuf::from(expand(value, paths));
    match is_file(&p) {
        Try::Timeout => item("timeout", "応答がありません。"),
        Try::Done(false) => item(missing_state, format!("ありません。{what}")),
        Try::Done(true) => item("ok", "あります。"),
    }
}

pub fn check_work(value: &str, paths: &Paths) -> J {
    if value.trim().is_empty() {
        return item("missing", "未設定です。");
    }
    let d = PathBuf::from(expand(value, paths));
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    if !local.is_empty() && d.to_string_lossy().to_lowercase().starts_with(&local.to_lowercase()) {
        return item("missing", "%LOCALAPPDATA% の中は使えません（SymNavi から見えないことがある）。別の場所にしてください。");
    }
    writable(&d, true)
}

/// ログを書くフォルダ（<ログの出力パス>\actualsdashboard。空欄はこの PC の logs の下）
pub fn log_folder(value: &str, paths: &Paths) -> PathBuf {
    let text = strip_q(value);
    logsetup::tool_dir(&if text.is_empty() { paths.logs() } else { PathBuf::from(expand(&text, paths)) })
}

/// ログの出力パス。書けるかと、実際に書くフォルダ・ファイル名を返す。書けなくても止まらない（この PC へ書く）
pub fn check_log(value: &str, paths: &Paths) -> J {
    let folder = log_folder(value, paths);
    let today = Local::now().date_naive();
    let names = format!("{}・{}", logsetup::text_name(&logsetup::pc_name(), today), logsetup::event_name(&logsetup::pc_name(), today));
    let text = value.trim();
    let with_folder = |mut j: J| {
        j["folder"] = json!(folder.to_string_lossy());
        j
    };
    if text.is_empty() {
        return with_folder(item("ok", format!("未設定のため、この PC の {} に書きます（{names}）。共有フォルダを指定すると全 PC の分を 1 か所で見られます。", folder.display())));
    }
    if !is_full_path(&expand(text.trim_matches('"'), paths)) {
        return with_folder(item("missing", "フルパスで指定してください（例 \\\\サーバー\\共有\\logs または D:\\logs）。"));
    }
    let r = writable(&folder, true);
    if r["state"] == "ok" {
        return with_folder(item("ok", format!("使えます。{} に書きます（{names}）。", folder.display())));
    }
    with_folder(item(r["state"].as_str().unwrap_or(""), format!("{} このままでもツールは止まらず、この PC の {} に書きます。",
                                                               r["message"].as_str().unwrap_or(""), log_folder("", paths).display())))
}

pub fn check_all(values: &Map<String, J>, paths: &Paths) -> J {
    let v = |k: &str| match values.get(k) {
        None | Some(J::Null) => String::new(),
        Some(x) => super::settings::value_text(x),
    };
    let cred = credentials::status(paths);
    let server = v("symnavi_server");
    let server_item = if server.trim() == "NlmFaNgyNavd" {
        item("ok", "旧ツールと同じです。")
    } else if !server.trim().is_empty() {
        item("warn", "旧ツール（NlmFaNgyNavd）と違います。")
    } else {
        item("missing", "未設定です。")
    };
    let cred_item = if cred["ready"].as_bool() == Some(true) {
        item("ok", format!("登録済み（ID {}・{}）。", cred["id"].as_str().unwrap_or(""), cred["source"].as_str().unwrap_or("")))
    } else {
        item("missing", "未登録です。下の「SymNavi のログイン」で ID とパスワードを登録してください。")
    };
    let ced = v("conditions_export_dir");
    let ed = v("export_dir");
    json!({
        "rne_path": check_rne(&v("rne_path"), paths),
        "symnavi_exe": check_exe(&v("symnavi_exe"), paths, "warn",
            "この PC には SymNavi がありません。この PC ではデータ更新は使えません（集計は見られます）。設定は全 PC 共通なので、SymNavi のある PC の場所（旧ツールと同じ C:\\NAVICL\\bin\\SymNavi.exe）のままにしてください。"),
        "symnavi_server": server_item,
        "credentials": cred_item,
        "shared_dir": check_shared(&v("shared_dir"), paths),
        "conditions_export_dir": if !ced.is_empty() { writable(Path::new(&expand(&ced, paths)), true) } else { item("ok", "未設定のため、条件表は出力しません。") },
        "export_dir": if !ed.is_empty() { writable(Path::new(&expand(&ed, paths)), true) } else { item("missing", "未設定です。") },
        "log_dir": check_log(&v("log_dir"), paths),
        "work_dir": check_work(&v("work_dir"), paths),
        "cscript_path": check_exe(&v("cscript_path"), paths, "warn", "Excel 経由の予備の取り出しだけで使うので、ふつうは無くても動きます。"),
        "startup_wait_sec": item("ok", ""), "result_wait_sec": item("ok", ""),
    })
}
