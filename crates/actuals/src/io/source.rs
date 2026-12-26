//! 倉入実績の取り込み元（Python 版 actuals/source.py を移したもの）。
//!
//! 通常  RNEConverter が共有に出す <出力名>.sqlite3（表は rne_list.json の table_name、既定「仕掛」）。
//!       共有の上では開かない。手元に写してから読み取り専用で開き、すぐ閉じる（配布側の差し替えを妨げない）。
//! 予備  SymNavi が作った .xls（旧手順: SymNavi から Excel に出す）／ Excel からコピーした表の貼付け（旧 UserForm02〜10）。
use std::path::{Path, PathBuf};
use std::time::Duration;

use indexmap::IndexMap;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};

use crate::app::error::{AppError, Kind, Result};
use crate::app::sharedfile::{err_name, replace, within};
use crate::core::engine::Raw;
use crate::core::value::Value;

use super::csvpy;
use super::xls;

fn source_err(m: impl Into<String>) -> AppError {
    AppError::new(Kind::SourceError, m)
}

/// 取り込み元の (大きさ, 更新時刻 ns)。無ければ None。届かなければ SharedUnreachable。
pub fn probe(path: &Path, timeout: Duration) -> Result<Option<(u64, i128)>> {
    let p = path.to_path_buf();
    match within(move || std::fs::metadata(&p), timeout) {
        Ok(Ok(m)) => Ok(Some((m.len(), crate::app::sharedfile::mtime_ns(&m)))),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(Err(e)) => Err(AppError::new(Kind::SharedUnreachable, format!("取り込み元に届きません: {}（{}）", path.display(), err_name(&e)))),
        Err(_) => Err(AppError::new(Kind::SharedUnreachable, format!("取り込み元に届きません: {}（_TimedOut）", path.display()))),
    }
}

#[derive(Debug)]
pub struct SqliteSource {
    pub columns: Vec<String>,
    pub rows: Vec<Raw>,
    pub meta: IndexMap<String, String>,
    pub fingerprint: String,
    pub table: String,
}

fn cell(v: ValueRef) -> Value {
    match v {
        ValueRef::Null => Value::Empty,
        ValueRef::Integer(i) => Value::Int(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).to_string()),
        ValueRef::Blob(b) => Value::Text(String::from_utf8_lossy(b).to_string()),
    }
}

fn db_err(e: rusqlite::Error) -> AppError {
    source_err(format!("取り込み元を読めません（壊れているか SQLite ではありません）: {e}"))
}

pub fn read_sqlite(path: &Path, cache_dir: &Path, table: &str) -> Result<SqliteSource> {
    std::fs::create_dir_all(cache_dir)?;
    let Some(fp) = probe(path, Duration::from_secs(8))? else {
        return Err(source_err(format!("取り込み元のファイルがありません: {}", path.display())));
    };
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let local = cache_dir.join(format!("source_{name}"));
    let tmp = local.with_extension("copying");
    let (src, dst) = (path.to_path_buf(), tmp.clone());
    match within(move || std::fs::copy(&src, &dst), Duration::from_secs(60)) {
        Ok(Ok(_)) => replace(&tmp, &local).map_err(|e| AppError::new(Kind::SharedUnreachable, format!("取り込み元を写せません: {}（{e}）", path.display())))?,
        Ok(Err(e)) => return Err(AppError::new(Kind::SharedUnreachable, format!("取り込み元を写せません: {}（{e}）", path.display()))),
        Err(_) => return Err(AppError::new(Kind::SharedUnreachable, format!("取り込み元を写せません: {}（）", path.display()))),
    }
    let conn = Connection::open_with_flags(&local, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI).map_err(db_err)?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(db_err)?;
    let read = || -> Result<SqliteSource> {
        let mut st = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name").map_err(db_err)?;
        let names: Vec<String> = st.query_map([], |r| r.get(0)).map_err(db_err)?.collect::<rusqlite::Result<_>>().map_err(db_err)?;
        let mut meta = IndexMap::new();
        if names.iter().any(|n| n == "_meta") {
            let mut st = conn.prepare("SELECT key, value FROM _meta").map_err(db_err)?;
            let rows = st.query_map([], |r| Ok((r.get_ref(0)?.as_str().unwrap_or("").to_string(), py_text(r.get_ref(1)?)))).map_err(db_err)?;
            for r in rows {
                let (k, v) = r.map_err(db_err)?;
                meta.insert(k, v);
            }
        }
        let data_tables: Vec<&String> = names.iter().filter(|n| *n != "_meta").collect();
        let t = if !table.is_empty() {
            table.to_string()
        } else if let Some(m) = meta.get("table").filter(|s| !s.is_empty()) {
            m.clone()
        } else if data_tables.len() == 1 {
            data_tables[0].clone()
        } else {
            String::new()
        };
        if !data_tables.iter().any(|n| **n == t) {
            let have = if data_tables.is_empty() { "なし".to_string() } else { data_tables.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ") };
            return Err(source_err(format!("取り込み元に表「{}」がありません。ある表: {have}", if table.is_empty() { "（自動）" } else { table })));
        }
        let mut st = conn.prepare(&format!("SELECT * FROM \"{t}\"")).map_err(db_err)?;
        let columns: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows = Vec::new();
        let mut q = st.query([]).map_err(db_err)?;
        while let Some(r) = q.next().map_err(db_err)? {
            let mut rec = Raw::new();
            for (i, c) in columns.iter().enumerate() {
                rec.insert(c.clone(), cell(r.get_ref(i).map_err(db_err)?));
            }
            rows.push(rec);
        }
        // 写す直前の（大きさ・更新時刻）
        Ok(SqliteSource { columns, rows, meta, fingerprint: format!("{}-{}", fp.0, fp.1), table: t })
    };
    read()
}

fn py_text(v: ValueRef) -> String {
    match v {
        ValueRef::Null => String::new(),
        other => cell(other).py_str(),
    }
}

fn split_rows(lines: Vec<Vec<String>>) -> (Vec<String>, Vec<Raw>) {
    let header: Vec<String> = lines[0].iter().map(|h| h.trim().to_string()).collect();
    let mut rows = Vec::new();
    for r in &lines[1..] {
        let mut rec = Raw::new();
        for (i, h) in header.iter().enumerate() {
            if h.is_empty() {
                continue;
            }
            rec.insert(h.clone(), Value::Text(r.get(i).cloned().unwrap_or_default()));
        }
        rows.push(rec);
    }
    (header.into_iter().filter(|h| !h.is_empty()).collect(), rows)
}

fn py_strip_nonempty(r: &[String]) -> bool {
    r.iter().any(|c| !c.trim().is_empty())
}

/// Excel からコピーした表（タブ区切り、1 行目が見出し）。
pub fn parse_pasted(text: &str) -> Result<(Vec<String>, Vec<Raw>)> {
    let text = text.trim_start_matches('\u{feff}');
    let lines: Vec<Vec<String>> = csvpy::read(text, '\t').into_iter().filter(|r| py_strip_nonempty(r)).collect();
    if lines.is_empty() {
        return Err(source_err("貼り付けた内容が空です。"));
    }
    Ok(split_rows(lines))
}

/// SymNavi が保存した .xls（Excel 97-2003）。Page1（無ければ先頭のシート）を読む。
pub fn read_xls_bytes(data: &[u8], cache_dir: &Path) -> Result<(Vec<String>, Vec<Raw>)> {
    std::fs::create_dir_all(cache_dir)?;
    let p: PathBuf = cache_dir.join("upload.xls");
    std::fs::write(&p, data)?;
    let res = xls::read_xls(&p, "Page1");
    let _ = std::fs::remove_file(&p);
    let (_, lines) = res.map_err(|e| source_err(format!("xls を読めません: {e}")))?;
    if lines.is_empty() {
        return Err(source_err("xls にデータがありません。"));
    }
    let mut kept = vec![lines[0].clone()];
    kept.extend(lines[1..].iter().filter(|r| py_strip_nonempty(r)).cloned());
    Ok(split_rows(kept))
}
