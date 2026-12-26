//! CSV の書き出し（Python 版 actuals/export.py を移したもの。ダウンロードはしない。設定したフォルダに書く）。
//!
//! python-web-tools（order_export.py）と同じ書き方: utf-8-sig（Excel でそのまま開ける）、
//! 先頭が 0 の番号は ="0123" にして Excel に消されないようにする。
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::Local;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{Map, Value as J};

use crate::app::error::Result;
use crate::app::logsetup;
use crate::app::sharedfile::replace;

use super::csvpy;

static LEAD0: Lazy<Regex> = Lazy::new(|| Regex::new(r"^0\d+$").unwrap());
static UNSAFE: Lazy<Regex> = Lazy::new(|| Regex::new(r#"[\\/:*?"<>|\s]+"#).unwrap());

/// 先頭が 0 の番号を ="0123" に（文字の時だけ）
pub fn excel_text(v: &J) -> String {
    match v {
        J::String(s) if LEAD0.is_match(s) => format!("=\"{s}\""),
        J::Null => String::new(),
        other => logsetup::py_str(other),
    }
}

pub fn safe_name(s: &str) -> String {
    UNSAFE.replace_all(s, "_").trim_matches('_').to_string()
}

/// 見出しと行を CSV に書く。戻り値は書いたファイル
pub fn write_csv(folder: &Path, name: &str, header: &[String], rows: &[Vec<J>], what: &str) -> Result<PathBuf> {
    let t0 = Instant::now();
    std::fs::create_dir_all(folder)?;
    let path = folder.join(format!("{}_{}.csv", safe_name(name), Local::now().format("%Y%m%d_%H%M%S")));
    logsetup::using(&path);
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        f.write_all("\u{feff}".as_bytes())?;
        f.write_all(csvpy::row(header, ',').as_bytes())?;
        for r in rows {
            let cells: Vec<String> = r.iter().map(excel_text).collect();
            f.write_all(csvpy::row(&cells, ',').as_bytes())?;
        }
        f.flush()?;
    }
    replace(&tmp, &path)?;
    logsetup::saved(what, &path, Some(rows.len() as i64), t0.elapsed().as_secs_f64(), Map::new());
    Ok(path)
}

/// エクスプローラーで開く（Windows のみ。旧 UserForm03「同一フォルダを開く」）
pub fn open_folder(path: &Path) -> bool {
    if cfg!(windows) {
        std::process::Command::new("explorer.exe").arg(path).spawn().is_ok()
    } else {
        false
    }
}
