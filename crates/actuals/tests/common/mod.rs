//! 試験で共通に使うもの（Python 版 tests/helpers.py にあたる）
#![allow(dead_code)]
use std::path::{Path, PathBuf};

use serde_json::Value as J;

pub fn here(p: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(p)
}

pub fn golden() -> J {
    serde_json::from_str(&std::fs::read_to_string(here("tests/fixtures/golden_202206.json")).unwrap()).unwrap()
}

pub struct Tmp(pub PathBuf);

impl Tmp {
    pub fn new(tag: &str) -> Tmp {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("actuals-{tag}-{n:x}-{}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// RNEConverter が出す形の SQLite（tests/helpers.write_source と同じ: 列ごとに、1 つでも文字があれば全部を文字に）
pub fn write_source(path: &Path, header: &[String], rows: &[&J], table: &str) {
    let _ = std::fs::remove_file(path);
    let conn = rusqlite::Connection::open(path).unwrap();
    let cols: Vec<String> = header.iter().map(|h| format!("\"{h}\"")).collect();
    conn.execute(&format!("CREATE TABLE \"{table}\" ({})", cols.join(", ")), []).unwrap();
    let text_cols: Vec<bool> = header.iter().map(|h| rows.iter().any(|r| !r[h].is_null() && !r[h].is_number())).collect();
    for r in rows {
        let vals: Vec<rusqlite::types::Value> = header.iter().zip(&text_cols).map(|(h, tc)| {
            let v = &r[h];
            if v.is_null() {
                rusqlite::types::Value::Text(String::new())
            } else if *tc {
                rusqlite::types::Value::Text(match v {
                    J::String(s) => s.clone(),
                    J::Number(n) if n.as_f64().map(|f| f.fract() == 0.0).unwrap_or(false) => (n.as_f64().unwrap() as i64).to_string(),
                    other => other.to_string(),
                })
            } else {
                actuals::app::stores::sql_v(v)
            }
        }).collect();
        let qs = vec!["?"; header.len()].join(",");
        conn.execute(&format!("INSERT INTO \"{table}\" VALUES ({qs})"), rusqlite::params_from_iter(vals)).unwrap();
    }
    conn.execute_batch(&format!("CREATE TABLE _meta (key TEXT PRIMARY KEY, value TEXT);
        INSERT INTO _meta VALUES ('generated_at', '2026-01-01T00:00:00'), ('table', '{table}'), ('run_id', 'test');")).unwrap();
}

pub fn header(g: &J) -> Vec<String> {
    g["header"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}
