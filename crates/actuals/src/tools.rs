//! 照合の道具（Python 版 tools/compare_with_vba.py・tools/make_golden.py を移したもの）。exe のサブコマンドから呼ぶ。
//!
//! ```text
//! 倉入実績集計.exe --compare-vba <旧ツールで集計したブック.xlsm>        並行運用中の突き合わせ
//! 倉入実績集計.exe --make-golden <受領ブック.xlsm> <出力.json>         照合用の正解データを作る
//! ```
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use serde_json::{json, Map, Value as J};

use crate::app::error::{AppError, Result};
use crate::app::pyjson;
use crate::core::aggregate as A;
use crate::core::conditions::ConditionSet;
use crate::core::engine::{GENBA, TAIYO};
use crate::core::value::Value;
use crate::io::xlsm;

fn overrides_of(wb: &xlsm::Workbook) -> Result<(usize, HashMap<String, i64>)> {
    let ov = xlsm::read_overrides(wb, "修正")?;
    Ok((ov.len(), ov.iter().filter_map(|(k, v)| v.as_f64().map(|f| (k.clone(), f as i64))).collect()))
}

fn same_num(a: Option<f64>, b: &Value) -> bool {
    match (a, b.as_f64()) {
        (None, None) => b.is_empty(),
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => false,
    }
}

fn show(a: Option<f64>) -> String {
    a.map(|x| if x.fract() == 0.0 && x.abs() < 1e15 { format!("{}", x as i64) } else { format!("{x}") }).unwrap_or_else(|| "None".into())
}

fn show_v(v: &Value) -> String {
    match v {
        Value::Empty => "None".into(),
        Value::Text(s) => format!("'{s}'"),
        other => other.py_str(),
    }
}

/// 旧ツールで集計したブックと、このツールの判定・集計を突き合わせる。
/// 1. 旧 VBA と同じ判定方式で、修正シート（自動グループ・単重・枚数・直・年月日）と月集計が一致するか
/// 2. 修正版の判定方式（既定）で、どのロットの振り分けが変わるか
/// 戻り値（終了コード）: 0 = 全件一致、1 = 差がある
pub fn compare_vba(path: &Path, out: &mut dyn Write) -> Result<i32> {
    let wb = xlsm::Workbook::open(path)?;
    let (_header, rows) = xlsm::read_data_rows(&wb, "DATA")?;
    let cs = xlsm::read_conditions(&wb, "設定")?;
    let (n_ov, overrides) = overrides_of(&wb)?;
    let cal = if wb.value("月集計", 2, 2)?.py_str().starts_with("太陽") { TAIYO } else { GENBA };
    let label = { let v = wb.value("月集計", 2, 4)?; if v.is_empty() { String::new() } else { v.py_str() } };
    let w = |e: std::io::Error| AppError::internal("OSError", e.to_string());
    writeln!(out, "ブック: {}  行: {}  手動訂正: {n_ov}  暦: {cal}  集計月: {label}",
             path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), rows.len()).map_err(w)?;
    let legacy = cs.vba_compatible();
    let got = A::make_rows(&rows, &legacy, &overrides);
    let mut diffs: Vec<String> = Vec::new();
    for (i, r) in got.iter().enumerate() {
        let row = i + 2;
        let v = |c: usize| wb.value("修正", row, c);
        let lot = v(11)?;
        if r.lot.lot != lot.py_str() || lot.is_empty() {
            diffs.push(format!("  {} ロット: Web版='{}' 旧ツール={}", r.lot.lot, r.lot.lot, show_v(&lot)));
        }
        let auto = v(2)?;
        if !same_num(r.auto.map(|a| a as f64), &auto) {
            diffs.push(format!("  {} 自動グループ: Web版={} 旧ツール={}", r.lot.lot, show(r.auto.map(|a| a as f64)), show_v(&auto)));
        }
        let uw = v(8)?;
        if !same_num(Some(r.lot.unit_w), &uw) {
            diffs.push(format!("  {} 計算単重: Web版={} 旧ツール={}", r.lot.lot, r.lot.unit_w, show_v(&uw)));
        }
        let cnt = v(9)?;
        if !same_num(r.lot.count.map(|c| c as f64), &cnt) {
            diffs.push(format!("  {} 枚数: Web版={} 旧ツール={}", r.lot.lot, show(r.lot.count.map(|c| c as f64)), show_v(&cnt)));
        }
        let (y, m, d) = r.lot.ymd(cal);
        let (ey, em, ed) = (v(5)?, v(6)?, v(7)?);
        if !(same_num(y.map(f64::from), &ey) && same_num(m.map(f64::from), &em) && same_num(d.map(f64::from), &ed)) {
            diffs.push(format!("  {} 年月日: Web版=({}, {}, {}) 旧ツール=({}, {}, {})", r.lot.lot, show(y.map(f64::from)), show(m.map(f64::from)),
                               show(d.map(f64::from)), show_v(&ey), show_v(&em), show_v(&ed)));
        }
        if cal == GENBA {
            let ch = v(23)?;
            if !same_num(Some(r.lot.choku as f64), &ch) {
                diffs.push(format!("  {} 直: Web版={} 旧ツール={}", r.lot.lot, r.lot.choku, show_v(&ch)));
            }
        }
    }
    writeln!(out, "[1] 修正シート（旧 VBA と同じ判定方式）: {}", if diffs.is_empty() { "全件一致".to_string() } else { format!("{} 件の差", diffs.len()) }).map_err(w)?;
    for d in diffs.iter().take(50) {
        writeln!(out, "{d}").map_err(w)?;
    }
    let mut mdiff = 0;
    if let Some((y, m)) = label.split_once('/').and_then(|(a, b)| Some((a.trim().parse::<i32>().ok()?, b.trim().parse::<i32>().ok()?))) {
        let mat = A::month_matrix(&got, &legacy.names(), cal, y, m);
        for (gi, g) in mat["groups"].as_array().unwrap().iter().enumerate() {
            if g["named"] != json!(true) {
                continue;
            }
            for d in 0..31 {
                let ew = wb.value("月集計", gi + 4, d + 6)?.as_f64().unwrap_or(0.0);
                let ec = wb.value("月集計", gi + 20, d + 6)?.as_f64().unwrap_or(0.0);
                let (gw, gc) = (g["weight"][d].as_f64().unwrap_or(0.0), g["count"][d].as_f64().unwrap_or(0.0));
                if (gw - ew).abs() > 1e-6 || gc != ec {
                    mdiff += 1;
                    if mdiff <= 20 {
                        writeln!(out, "  月集計 {} {}日: Web版 {} / {}  旧ツール {} / {}", g["name"].as_str().unwrap_or(""), d + 1, gw, gc as i64,
                                 show_v(&wb.value("月集計", gi + 4, d + 6)?), show_v(&wb.value("月集計", gi + 20, d + 6)?)).map_err(w)?;
                    }
                }
            }
        }
        writeln!(out, "[2] 月集計（{label}）: {}", if mdiff == 0 { "全セル一致".to_string() } else { format!("{mdiff} セルの差") }).map_err(w)?;
    }
    let fixed = A::make_rows(&rows, &cs, &overrides);
    let names = cs.names();
    let changed: Vec<(&A::Row, &A::Row)> = got.iter().zip(fixed.iter()).filter(|(o, n)| o.auto != n.auto).collect();
    writeln!(out, "[3] 修正版の判定方式で振り分けが変わるロット: {} 件", changed.len()).map_err(w)?;
    let name_of = |a: Option<usize>| a.map(|g| format!("{g} {}", names.get(g - 1).cloned().unwrap_or_default())).unwrap_or_else(|| "未分類".into());
    for (o, n) in changed.iter().take(100) {
        writeln!(out, "  {}: {} → {}（重量 {}）", o.lot.lot, name_of(o.auto), name_of(n.auto), show(o.lot.weight)).map_err(w)?;
    }
    Ok(if diffs.is_empty() && mdiff == 0 { 0 } else { 1 })
}

/// 受領ブックから照合用の正解データ（tests/fixtures/golden_*.json）を作る。旧 VBA が保存した結果（修正・月集計・ｸﾞﾗﾌ シートの値）をそのまま書き出す
pub fn make_golden(src: &Path, dst: &Path) -> Result<String> {
    let wb = xlsm::Workbook::open(src)?;
    let (header, rows) = xlsm::read_data_rows(&wb, "DATA")?;
    let cs: ConditionSet = xlsm::read_conditions(&wb, "設定")?;
    let ov = xlsm::read_overrides(&wb, "修正")?;
    let n = rows.len();
    let v = |s: &str, r: usize, c: usize| -> Result<J> { Ok(wb.value(s, r, c)?.to_json()) };
    let mut fix = Map::new();
    for r in 2..n + 2 {
        fix.insert(r.to_string(), json!({"auto": v("修正", r, 2)?, "year": v("修正", r, 5)?, "month": v("修正", r, 6)?, "day": v("修正", r, 7)?,
                                         "unit_w": v("修正", r, 8)?, "count": v("修正", r, 9)?, "lot": v("修正", r, 11)?, "choku": v("修正", r, 23)?}));
    }
    let grid = |rs: std::ops::Range<usize>, cs_: std::ops::Range<usize>| -> Result<J> {
        let mut o = Vec::new();
        for r in rs {
            let mut line = Vec::new();
            for c in cs_.clone() {
                line.push(v("月集計", r, c)?);
            }
            o.push(J::Array(line));
        }
        Ok(J::Array(o))
    };
    let line = |r: usize| -> Result<J> { Ok(J::Array((6..37).map(|c| v("月集計", r, c)).collect::<Result<Vec<_>>>()?)) };
    let month = json!({"label": v("月集計", 2, 4)?, "calendar": v("月集計", 2, 2)?,
                       "names": (4..19).map(|r| v("月集計", r, 4)).collect::<Result<Vec<_>>>()?,
                       "weight": grid(4..19, 6..37)?, "count": grid(20..35, 6..37)?, "day_weight": line(3)?, "day_count": line(19)?});
    let mut sel_row = None;
    for r in 3..19 {
        if wb.value("ｸﾞﾗﾌ", r, 2)?.py_str() == "レ" {
            sel_row = Some(r);
            break;
        }
    }
    let sel_row = sel_row.ok_or_else(|| AppError::user("ｸﾞﾗﾌ シートに「レ」の付いた行がありません"))?;
    let last = wb.max_row("ｸﾞﾗﾌ", Some(27))?;
    let gv = |r: usize, c: usize| v("ｸﾞﾗﾌ", r, c);
    // Python の「値 or 0」（空・0・0.0・偽は 0）
    let zero = |j: J| if j.is_null() || j == json!("") || j == json!(false) || j.as_f64() == Some(0.0) { json!(0) } else { j };
    let mut detail = Vec::new();
    for r in 3..last + 1 {
        detail.push(J::Array((23..48).map(|c| gv(r, c)).collect::<Result<Vec<_>>>()?));
    }
    let mut shift = Vec::new();
    for r in 3..34 {
        shift.push(J::Array((10..16).map(|c| gv(r, c).map(zero)).collect::<Result<Vec<_>>>()?));
    }
    let mut total = Vec::new();
    for r in 3..34 {
        total.push(J::Array([8, 9].iter().map(|c| gv(r, *c).map(zero)).collect::<Result<Vec<_>>>()?));
    }
    let hits = (3..19).map(|r| gv(r, 5)).collect::<Result<Vec<_>>>()?;
    let graph = json!({"selected_row": sel_row, "detail": detail, "shift": shift, "total": total, "hits": hits});
    let out = json!({
        "source": src.file_name().map(|x| x.to_string_lossy().to_string()).unwrap_or_default(), "header": header,
        "rows": rows.iter().map(|r| J::Object(r.iter().map(|(k, x)| (k.clone(), x.to_json())).collect())).collect::<Vec<_>>(),
        "conditions": cs.to_json(), "overrides": J::Object(ov.iter().map(|(k, x)| (k.clone(), x.to_json())).collect()),
        "expected": {"fix": fix, "month": month, "graph": graph},
    });
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(dst, pyjson::dumps_indent(&out, 0))?;
    Ok(format!("{}: rows={n} overrides={} detail={}", dst.display(), ov.len(), graph["detail"].as_array().map(|a| a.len()).unwrap_or(0)))
}
