//! 画面から呼ぶ処理（Service）を、Python 版と同じ順に呼んで結果を比べる（tests/reference/service.json）。
//!
//! 呼ぶ順と引数は移行前の Python 版 tools/dump_reference.py の service_scenario が決めた（reference/README.md。ここは読んでその通りに呼ぶだけ）。
//! 時刻・一時フォルダなど毎回変わるものは、Python 版と同じ規則（norm）で除いてから比べる。
mod common;

use std::path::Path;
use std::sync::Arc;

use actuals::app::error::AppError;
use actuals::app::service::{Sel, Service};
use actuals::app::settings::Paths;
use actuals::core::value::Value;
use common::*;
use indexmap::IndexMap;
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Map, Value as J};

const VOLATILE: [&str; 8] = ["at", "updated_at", "generated_at", "pid", "elapsed", "started", "app", "fingerprint"];
static TS: Lazy<Regex> = Lazy::new(|| Regex::new(r"_\d{8}_\d{6}(\.csv|\.sqlite3)").unwrap());
static TIME: Lazy<Regex> = Lazy::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}").unwrap());

fn norm(v: &J, tmp: &str) -> J {
    match v {
        J::Object(m) => J::Object(m.iter().filter(|(k, _)| !VOLATILE.contains(&k.as_str())).map(|(k, x)| (k.clone(), norm(x, tmp))).collect()),
        J::Array(a) => J::Array(a.iter().map(|x| norm(x, tmp)).collect()),
        J::String(s) => {
            let mut s = s.replace(tmp, "<TMP>").replace('\\', "/");
            // この PC の名前・人の名前（CI の PC でも同じ正解になるように）
            for (who, tag) in [(actuals::app::sharedfile::who_pc(), "<PC>"), (actuals::app::sharedfile::who_user(), "<USER>")] {
                if !who.is_empty() {
                    s = s.replace(&who, tag);
                }
            }
            let s = TS.replace_all(&s, "_<TS>$1").to_string();
            J::String(TIME.replace_all(&s, "<TIME>").to_string())
        }
        other => other.clone(),
    }
}

fn i(v: &J) -> i32 {
    v.as_i64().unwrap() as i32
}

fn s(v: &J) -> String {
    v.as_str().unwrap().to_string()
}

fn oi(v: &J) -> Option<i32> {
    v.as_i64().map(|x| x as i32)
}

fn csv_of(r: J) -> J {
    let mut m = r.as_object().unwrap().clone();
    let text = std::fs::read_to_string(m["path"].as_str().unwrap()).unwrap();
    m.insert("text".into(), json!(text));
    J::Object(m)
}

fn cond_db(p: &Path) -> J {
    let con = rusqlite::Connection::open(p).unwrap();
    let mut st = con.prepare("PRAGMA table_info(\"条件表\")").unwrap();
    let cols: Vec<String> = st.query_map([], |r| Ok(format!("{} {}", r.get::<_, String>(1)?, r.get::<_, String>(2)?))).unwrap().map(|x| x.unwrap()).collect();
    let mut st = con.prepare("SELECT * FROM \"条件表\"").unwrap();
    let n = cols.len();
    let mut rows = Vec::new();
    let mut types = Vec::new();
    let mut q = st.query([]).unwrap();
    while let Some(r) = q.next().unwrap() {
        let mut line = Vec::new();
        let mut ty = Vec::new();
        for k in 0..n {
            use rusqlite::types::ValueRef as V;
            let (v, t) = match r.get_ref(k).unwrap() {
                V::Null => (J::Null, "null"),
                V::Integer(x) => (json!(x), "integer"),
                V::Real(x) => (json!(x), "real"),
                V::Text(x) => (json!(String::from_utf8_lossy(x)), "text"),
                V::Blob(_) => (J::Null, "blob"),
            };
            line.push(v);
            ty.push(json!(t));
        }
        rows.push(J::Array(line));
        types.push(J::Array(ty));
    }
    let mut st = con.prepare("SELECT * FROM \"情報\"").unwrap();
    let info: Map<String, J> = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap()
        .map(|x| x.unwrap()).filter(|(k, _)| k != "出力日時").map(|(k, v)| (k, json!(v))).collect();
    json!({"columns": cols, "rows": rows, "types": types, "info": info})
}

#[test]
fn test_service_same_as_python() {
    let reference: J = serde_json::from_str(&std::fs::read_to_string(here("tests/reference/service.json")).unwrap()).unwrap();
    let g = golden();
    let t = Tmp::new("svc");
    let tmp = t.0.to_string_lossy().to_string();
    std::env::set_var("ACTUALS_TOOL_CONFIG", t.0.join("tool"));
    // 記録に残る PC・人の名前（移行前の Python 版 tools/dump_reference.py と同じ）
    for (k, v) in [("USERNAME", "試験者"), ("USER", "試験者"), ("COMPUTERNAME", "試験PC")] {
        std::env::set_var(k, v);
    }
    let paths = Paths::new(t.0.join("home"));
    {
        let svc0 = Service::new(paths.clone());
        let mut ch = Map::new();
        ch.insert("shared_dir".into(), json!(t.0.join("share").to_string_lossy()));
        ch.insert("export_dir".into(), json!(t.0.join("out").to_string_lossy()));
        ch.insert("conditions_export_dir".into(), json!(t.0.join("cond").to_string_lossy()));
        svc0.settings.save(&ch, &svc0.settings.revision()).unwrap();
    }
    let svc = Arc::new(Service::new(paths));
    let rows: Vec<&J> = g["rows"].as_array().unwrap().iter().collect();
    write_source(&t.0.join("KURAIRE.sqlite3"), &header(&g), &rows, "倉入実績");

    let unarg = |a: &J| -> J {
        match a {
            J::String(x) => J::String(x.replace("<TMP>", &tmp)),
            other => other.clone(),
        }
    };
    let steps = reference["steps"].as_array().unwrap();
    let mut failures = Vec::new();
    for (n, step) in steps.iter().enumerate() {
        let call = step["call"].as_str().unwrap();
        let a: Vec<J> = step["args"].as_array().unwrap().iter().map(unarg).collect();
        let res: Result<J, AppError> = match call {
            "import_sqlite" => svc.import_sqlite(&s(&a[0])),
            "import_paste" => svc.import_paste(&s(&a[0])),
            "import_overrides" => {
                let ov: IndexMap<String, Value> = g["overrides"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect();
                svc.master().import_overrides(&ov, "試験の訂正").map(|n| json!(n))
            }
            "state" => svc.state(),
            "set_override" => svc.set_override(&s(&a[0]), a[1].as_i64(), &s(&a[2]), a[3].as_i64()),
            "month" => Sel::parse(&a[3]).and_then(|sel| svc.month(i(&a[0]), i(&a[1]), &s(&a[2]), sel)),
            "cell_lots" => svc.cell_lots(i(&a[0]), i(&a[1]), &s(&a[2]), &s(&a[3]), oi(&a[4]), oi(&a[5])),
            "year" => svc.year(i(&a[0]), &s(&a[1])),
            "review" => svc.review(i(&a[0]), i(&a[1]), &s(&a[2])),
            "lot_detail" => svc.lot_detail(&s(&a[0]), &s(&a[1])),
            "find_lots" => svc.find_lots(&s(&a[0])).map(|v| json!(v)),
            "conditions" => svc.conditions(i(&a[0]), i(&a[1]), &s(&a[2])),
            "preview_conditions" => svc.preview_conditions(&a[0], i(&a[1]), i(&a[2]), &s(&a[3])),
            "try_lot" => svc.try_lot(&a[0], &s(&a[1]), &s(&a[2])),
            "save_conditions" => svc.save_conditions(&a[0]),
            "export_conditions_db" => Ok(cond_db(&t.0.join("cond").join(actuals::app::service::COND_EXPORT_NAME))),
            "export" => Sel::parse(&a[4]).and_then(|sel| svc.export(&s(&a[0]), i(&a[1]), i(&a[2]), &s(&a[3]), sel, i(&a[5]))).map(|r| {
                if s(&a[0]) == "bad" { r } else { csv_of(r) }
            }),
            "history_summary" => svc.history_summary(),
            "run_update" => svc.run_update(),
            other => panic!("知らない呼び出し: {other}"),
        };
        let label = format!("{n}: {call} {}", J::Array(step["args"].as_array().unwrap().clone()).to_string().chars().take(80).collect::<String>());
        match (res, step.get("error")) {
            (Ok(r), None) => {
                let got = norm(&r, &tmp);
                if !same(&got, &step["result"], false) {
                    failures.push(format!("{label}\n  {}", first_diff(&got, &step["result"], "")));
                }
            }
            (Err(e), Some(want)) => {
                let got = norm(&json!(e.message), &tmp);
                if &got != want || e.type_name() != step["type"].as_str().unwrap() {
                    failures.push(format!("{label}\n  断りが違う: {} {got} / 正解 {} {want}", e.type_name(), step["type"]));
                }
            }
            (Ok(r), Some(want)) => failures.push(format!("{label}\n  断るはずが通った（正解: {want}）: {}", r.to_string().chars().take(200).collect::<String>())),
            (Err(e), None) => failures.push(format!("{label}\n  通るはずが断った: {} {}", e.type_name(), e.message)),
        }
    }
    std::env::remove_var("ACTUALS_TOOL_CONFIG");
    assert!(failures.is_empty(), "Python 版と違う所が {} 件:\n{}", failures.len(), failures.join("\n"));
}

/// 同じか。グラフの描画計画（charts の下）は画面の JavaScript が描くだけなので、数は値で比べる（320 と 320.0 は同じ）。
/// それ以外（CSV・画面に出す数）は整数と小数も区別する（Python 版と同じ形で書き出すため）
fn same(a: &J, b: &J, chart: bool) -> bool {
    match (a, b) {
        (J::Object(x), J::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).map(|w| same(v, w, chart || k == "charts")).unwrap_or(false)),
        (J::Array(x), J::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q, chart)),
        (J::Number(x), J::Number(y)) if chart => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

/// 最初に違う所（どこが・何が）
fn first_diff(a: &J, b: &J, at: &str) -> String {
    let chart = at.contains(".charts");
    match (a, b) {
        (J::Object(x), J::Object(y)) => {
            for k in x.keys().chain(y.keys()) {
                match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) if !same(p, q, chart || k == "charts") => return first_diff(p, q, &format!("{at}.{k}")),
                    (Some(_), None) => return format!("{at}.{k}: Rust 版だけにある"),
                    (None, Some(q)) => return format!("{at}.{k}: Rust 版に無い（正解 {}）", q.to_string().chars().take(120).collect::<String>()),
                    _ => {}
                }
            }
            format!("{at}: ?")
        }
        (J::Array(x), J::Array(y)) => {
            if x.len() != y.len() {
                return format!("{at}: 長さ {} / 正解 {}", x.len(), y.len());
            }
            for (k, (p, q)) in x.iter().zip(y).enumerate() {
                if !same(p, q, chart) {
                    return first_diff(p, q, &format!("{at}[{k}]"));
                }
            }
            format!("{at}: ?")
        }
        _ => format!("{at}: {} / 正解 {}", a.to_string().chars().take(300).collect::<String>(), b.to_string().chars().take(300).collect::<String>()),
    }
}
