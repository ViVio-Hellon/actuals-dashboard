//! SymNavi の ID・パスワード（Python 版 credentials.py の移植。同じファイル・同じ順で探す）。
//!
//! 置き場所: ツールのフォルダの config\credentials.json（RNEConverter と同じ形 {"id", "pass"}）。
//! 無ければ、前の版でこの PC に登録したもの（<データの場所>\config）→ この PC の RNEConverter → 環境変数
//! RNE_SYMNAVI_ID / RNE_SYMNAVI_PASS の順。パスワードは画面に返さない・ログに残さない。
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{json, Value as J};

use super::error::{AppError, Kind, Result};
use super::logsetup;
use super::pyjson;
use super::settings::Paths;

#[derive(Clone, Default)]
pub struct Cred {
    pub id: String,
    pub pass: String,
}

fn read(p: &Path) -> Cred {
    let Ok(b) = std::fs::read(p) else { return Cred::default() };
    let s = String::from_utf8_lossy(&b).to_string();
    let Ok(d) = serde_json::from_str::<J>(s.trim_start_matches('\u{feff}')) else { return Cred::default() };
    let f = |k: &str| match d.get(k) {
        None | Some(J::Null) => String::new(),
        Some(J::String(x)) => x.clone(),
        Some(J::Bool(false)) => String::new(),
        Some(other) => super::settings::value_text(other),
    };
    Cred { id: f("id"), pass: f("pass") }
}

fn rneconverter_file() -> PathBuf {
    let base = match std::env::var("RNE_CONVERTER_HOME") {
        Ok(e) if !e.is_empty() => PathBuf::from(e),
        _ => std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default().join("RNEConverter"),
    };
    base.join("config").join("credentials.json")
}

/// (ID・パスワード, どこのものか)。読んだパスワードはログに出さないよう覚えさせる
pub fn load(paths: &Paths) -> (Cred, String) {
    let (c, w) = load_inner(paths);
    logsetup::secret(&c.pass);
    (c, w)
}

fn load_inner(paths: &Paths) -> (Cred, String) {
    let own = read(&paths.tool_config().join("credentials.json"));
    if !own.id.is_empty() && !own.pass.is_empty() {
        return (own, "このツール（全 PC 共通）".into());
    }
    let old = read(&paths.config().join("credentials.json"));
    if !old.id.is_empty() && !old.pass.is_empty() {
        return (old, "前の版でこの PC に登録したもの".into());
    }
    let rc = read(&rneconverter_file());
    if !rc.id.is_empty() && !rc.pass.is_empty() {
        return (rc, "この PC の RNEConverter に登録済みのもの".into());
    }
    let env = Cred { id: std::env::var("RNE_SYMNAVI_ID").unwrap_or_default(), pass: std::env::var("RNE_SYMNAVI_PASS").unwrap_or_default() };
    if !env.id.is_empty() && !env.pass.is_empty() {
        return (env, "環境変数".into());
    }
    (own, String::new())
}

pub fn status(paths: &Paths) -> J {
    let (c, w) = load(paths);
    json!({"id": c.id, "has_password": !c.pass.is_empty(), "ready": !c.id.is_empty() && !c.pass.is_empty(), "source": w})
}

/// password が空なら、登録済みのパスワードを残す（ID だけ変える）
pub fn save(paths: &Paths, user_id: &str, password: &str) -> Result<J> {
    let p = paths.tool_config().join("credentials.json");
    let cur = read(&p);
    let id = user_id.trim().to_string();
    if id.is_empty() {
        return Err(AppError::new(Kind::ValueError, "ID を入れてください。"));
    }
    let pass = if password.is_empty() { cur.pass } else { password.to_string() };
    if pass.is_empty() {
        return Err(AppError::new(Kind::ValueError, "パスワードを入れてください。"));
    }
    logsetup::secret(&pass);
    let t0 = Instant::now();
    let w = || -> std::io::Result<()> {
        std::fs::create_dir_all(p.parent().unwrap())?;
        let tmp = p.with_file_name(format!(".credentials.json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, pyjson::dumps_plain(&json!({"id": id, "pass": pass})))?;
        std::fs::rename(&tmp, &p)
    };
    w().map_err(|e| AppError::new(Kind::ValueError, format!(
        "ツールのフォルダに書けません（{}: {e}）。共有フォルダの書き込みの権限を確かめてください。", p.display())))?;
    logsetup::saved("SymNavi のログイン（中身は書かない）", &p, Some(1), t0.elapsed().as_secs_f64(), logsetup::fields(&[("id", json!(id))]));
    Ok(status(paths))
}
