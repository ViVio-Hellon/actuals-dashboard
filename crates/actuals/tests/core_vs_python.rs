//! 判定・集計・グラフを、Python 版の出力（tests/reference/core.json。移行前の Python 版 tools/dump_reference.py が作った。reference/README.md）と全件照合する。
//!
//! 受領ブック（2022/06）の 987 ロットについて、旧 VBA 方式・修正版・初期値（設備仕様）・順番を変えた条件表の 4 通り、
//! 判定の経過、月・年の集計、全グループの明細、直別、グラフの描画計画までを 1 つずつ比べる。
use std::collections::HashMap;

use actuals::core::aggregate as A;
use actuals::core::charts;
use actuals::core::conditions::{self as K, ConditionSet};
use actuals::core::engine::{classify, compute_lot, mat_match, Raw, GENBA, TAIYO};
use actuals::core::value::Value;
use actuals::core::vba;
use serde_json::{json, Value as J};

fn load(name: &str) -> J {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(name);
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn reference() -> &'static J {
    static R: std::sync::OnceLock<J> = std::sync::OnceLock::new();
    R.get_or_init(|| load("reference/core.json"))
}

fn golden() -> &'static J {
    static G: std::sync::OnceLock<J> = std::sync::OnceLock::new();
    G.get_or_init(|| load("fixtures/golden_202206.json"))
}

fn dec(e: &J) -> Value {
    match e["t"].as_str().unwrap() {
        "empty" => Value::Empty,
        "bool" => Value::Bool(e["v"].as_bool().unwrap()),
        "int" => Value::Int(e["v"].as_i64().unwrap()),
        "float" => Value::Float(e["v"].as_f64().unwrap()),
        "date" => Value::Date(vba::parse_datetime_str(e["v"].as_str().unwrap()).unwrap()),
        _ => Value::Text(e["v"].as_str().unwrap().to_string()),
    }
}

/// JSON を比べる（数は値で。整数と小数の書き分けは問わないが、値は 1e-9 の相対差まで）
fn same(a: &J, b: &J, path: &str) -> Result<(), String> {
    match (a, b) {
        (J::Number(x), J::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            if (x - y).abs() <= 1e-9 * 1f64.max(x.abs()) { Ok(()) } else { Err(format!("{path}: {x} != {y}")) }
        }
        (J::Array(x), J::Array(y)) => {
            if x.len() != y.len() {
                return Err(format!("{path}: 長さ {} != {}", x.len(), y.len()));
            }
            for (i, (p, q)) in x.iter().zip(y).enumerate() {
                same(p, q, &format!("{path}[{i}]"))?;
            }
            Ok(())
        }
        (J::Object(x), J::Object(y)) => {
            let mut kx: Vec<&String> = x.keys().collect();
            let mut ky: Vec<&String> = y.keys().collect();
            kx.sort();
            ky.sort();
            if kx != ky {
                return Err(format!("{path}: キー {kx:?} != {ky:?}"));
            }
            for k in x.keys() {
                same(&x[k], &y[k], &format!("{path}.{k}"))?;
            }
            Ok(())
        }
        _ if a == b => Ok(()),
        _ => Err(format!("{path}: {a} != {b}")),
    }
}

fn assert_same(rust: &J, py: &J, what: &str) {
    if let Err(e) = same(rust, py, what) {
        panic!("Python 版と違う: {e}");
    }
}

fn raw_rows(as_text: bool) -> Vec<Raw> {
    golden()["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            r.as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    let x = Value::from_json(v);
                    let x = if as_text {
                        match x {
                            Value::Empty => Value::text(""),
                            other => Value::Text(other.py_str()),
                        }
                    } else {
                        x
                    };
                    (k.clone(), x)
                })
                .collect()
        })
        .collect()
}

fn sets() -> HashMap<&'static str, ConditionSet> {
    let vba_cs = ConditionSet::from_json(&golden()["conditions"]);
    let mut m = HashMap::new();
    m.insert("vba", vba_cs.vba_compatible());
    m.insert("fixed", vba_cs.clone());
    m.insert("default", K::default_conditions());
    m.insert("moved", ConditionSet::from_json(&reference()["moved_conditions"]));
    m
}

fn ymd_json(t: (Option<i32>, Option<i32>, Option<i32>)) -> J {
    let f = |x: Option<i32>| x.map(|v| json!(v)).unwrap_or(J::Null);
    json!([f(t.0), f(t.1), f(t.2)])
}

#[test]
fn vba_functions_match_python() {
    let r = &reference()["vba"];
    let vals: Vec<Value> = r["values"].as_array().unwrap().iter().map(dec).collect();
    for (i, v) in vals.iter().enumerate() {
        let want = r["val"][i].as_f64().unwrap();
        assert_eq!(vba::vba_val(v), want, "Val({v:?})");
        assert_eq!(vba::excel_value(v), dec(&r["excel"][i]), "excel_value({v:?})");
        assert_eq!(vba::like_contains(v, "S"), r["like"][i].as_bool().unwrap(), "Like({v:?})");
    }
    for row in r["round"].as_array().unwrap() {
        let x = row[0].as_f64().unwrap();
        assert_eq!(vba::vba_round(x, 0), row[1].as_f64().unwrap(), "round0 {x}");
        assert_eq!(vba::vba_round(x, 2), row[2].as_f64().unwrap(), "round2 {x}");
        assert_eq!(vba::vba_round(x, 3), row[3].as_f64().unwrap(), "round3 {x}");
        assert_eq!(vba::format_fixed(&Value::Float(x), 2), row[4].as_str().unwrap(), "fmt2 {x}");
        assert_eq!(vba::format_fixed(&Value::Float(x), 3), row[5].as_str().unwrap(), "fmt3 {x}");
    }
    let others = [Value::Empty, Value::text(""), Value::text("61S"), Value::Int(5), Value::Float(2.5)];
    for (i, v) in others.iter().enumerate() {
        assert_eq!(vba::format_fixed(v, 2), r["format_fixed_other"][i].as_str().unwrap());
    }
    let n = vals.len();
    for (i, a) in vals.iter().enumerate() {
        for (j, b) in vals.iter().enumerate() {
            assert_eq!(vba::variant_cmp(a, b) as i64, r["cmp"][i * n + j].as_i64().unwrap(), "cmp({a:?}, {b:?})");
        }
    }
    for (mi, m) in r["mat_cases"].as_array().unwrap().iter().enumerate() {
        let m = dec(m);
        for (i, v) in vals.iter().enumerate() {
            assert_eq!(mat_match(&m, v), r["mat"][mi][i].as_bool().unwrap(), "mat_match({m:?}, {v:?})");
        }
    }
}

#[test]
fn conditions_match_python() {
    let r = &reference()["conditions"];
    assert_same(&K::default_conditions().to_json(), &r["default"], "default");
    assert_same(&K::vba_sheet_conditions().to_json(), &r["vba_sheet"], "vba_sheet");
    // 受領ブックの設定シートと、旧シートとして持っている条件表が同じ
    assert_eq!(K::vba_sheet_conditions().rows, ConditionSet::from_json(&golden()["conditions"]).rows);
    let cells = r["parse_cells"].as_array().unwrap();
    for kind in ["num", "mat", "name", "flag"] {
        for (i, c) in cells.iter().enumerate() {
            assert_eq!(K::parse_cell(kind, c), dec(&r["parse"][kind][i]), "parse_cell({kind}, {c})");
        }
    }
    let bad = ConditionSet::from_json(&r["validate_bad"]["conditions"]);
    assert_same(&json!(K::validate(&bad)), &r["validate_bad"]["problems"], "validate");
    assert!(K::validate(&K::default_conditions()).is_empty());
    assert_same(&json!(K::blank_warnings(&K::vba_sheet_conditions())), &r["blank_warnings_vba"], "blank_warnings");
    let mut d = K::default_conditions().to_json();
    d["order"] = r["order_case"]["input"].clone();
    assert_same(&json!(ConditionSet::from_json(&d).order), &r["order_case"]["order"], "order");
    // 保存の形を読み直しても同じ
    let cs = K::default_conditions();
    assert_eq!(ConditionSet::from_json(&cs.to_json()), cs);
}

fn check_lots(name: &str, cs: &ConditionSet, rows: &[Raw]) {
    let want = reference()["lots"][name].as_array().unwrap();
    assert_eq!(rows.len(), want.len());
    for (i, raw) in rows.iter().enumerate() {
        let w = &want[i];
        let lot = compute_lot(raw);
        let j = classify(&lot, cs, !w["trace"].is_null());
        let got = json!({
            "lot": lot.lot, "auto": j.group, "simul": j.simul, "unit_w": lot.unit_w, "count": lot.count,
            "weight": lot.weight, "is_plate": lot.is_plate, "shape10": lot.shape10, "choku": lot.choku,
            "genba": ymd_json(lot.genba), "taiyo": ymd_json(lot.taiyo),
            "trace": j.trace.map(J::Array).unwrap_or(J::Null),
        });
        assert_same(&got, w, &format!("{name} 行 {} ({})", i + 2, lot.lot));
    }
}

#[test]
fn lots_match_python_all_rule_sets() {
    let s = sets();
    let rows = raw_rows(false);
    for name in ["vba", "fixed", "default", "moved"] {
        check_lots(name, &s[name], &rows);
    }
    // 値がすべて文字で来ても（Excel から貼付け・混在列の SQLite）同じ
    check_lots("vba_text", &s["vba"], &raw_rows(true));
}

#[test]
fn golden_book_values() {
    // 受領ブックの保存値（修正シート 987 行）と直接比べる（Python を通さない確認）
    let g = golden();
    let cs = sets()["vba"].clone();
    let ov: HashMap<String, i64> =
        g["overrides"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap())).collect();
    let rows = A::make_rows(&raw_rows(false), &cs, &ov);
    let fix = g["expected"]["fix"].as_object().unwrap();
    assert_eq!(rows.len(), fix.len());
    for (i, r) in rows.iter().enumerate() {
        let e = &fix[&(i + 2).to_string()];
        assert_eq!(r.lot.lot, e["lot"].as_str().unwrap());
        assert_eq!(r.auto.map(|x| x as i64), e["auto"].as_i64(), "行 {}", i + 2);
        assert!((r.lot.unit_w - e["unit_w"].as_f64().unwrap()).abs() < 1e-9);
        assert_eq!(r.lot.count, e["count"].as_i64());
        assert_eq!(r.lot.choku as i64, e["choku"].as_i64().unwrap());
        assert_eq!(ymd_json(r.lot.ymd(GENBA)), json!([e["year"], e["month"], e["day"]]));
    }
    // 月集計（14 グループ × 31 日）
    let m = &g["expected"]["month"];
    let names = cs.names();
    let got = A::month_matrix(&rows, &names, GENBA, 2022, 6);
    for (gi, gr) in got["groups"].as_array().unwrap().iter().enumerate() {
        if gr["named"].as_bool() != Some(true) {
            continue;
        }
        for d in 0..31 {
            assert!((gr["weight"][d].as_f64().unwrap() - m["weight"][gi][d].as_f64().unwrap()).abs() < 1e-6);
            assert_eq!(gr["count"][d], m["count"][gi][d]);
        }
    }
    // 修正版で変わるのは、旧 VBA で未分類だった 17 件だけ
    let fixed = A::make_rows(&raw_rows(false), &sets()["fixed"], &HashMap::new());
    let old = A::make_rows(&raw_rows(false), &cs, &HashMap::new());
    let changed: Vec<_> = old.iter().zip(&fixed).filter(|(o, n)| o.auto != n.auto).collect();
    assert_eq!(changed.len(), 17);
    assert!(changed.iter().all(|(o, _)| o.auto.is_none()));
}

#[test]
fn aggregates_and_charts_match_python() {
    let s = sets();
    let g = golden();
    for name in ["vba", "default"] {
        let cs = &s[name];
        let ov: HashMap<String, i64> = if name == "vba" {
            g["overrides"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), v.as_i64().unwrap())).collect()
        } else {
            HashMap::new()
        };
        let rows = A::make_rows(&raw_rows(false), cs, &ov);
        let names = cs.names();
        let (y, m) = (2022, 6);
        for cal in [GENBA, TAIYO] {
            let want = &reference()["agg"][name][cal];
            let tag = format!("{name}/{cal}");
            let mat = A::month_matrix(&rows, &names, cal, y, m);
            assert_same(&mat, &want["month"], &format!("{tag} month"));
            let mut sels: Vec<Option<i64>> = vec![None];
            sels.extend((1..=15).filter(|&k| !names[k - 1].is_empty()).map(|k| Some(k as i64)));
            for sel in sels {
                let key = sel.map(|x| x.to_string()).unwrap_or_else(|| "all".into());
                let w = &want["detail"][&key];
                let det = A::detail_rows(&rows, cal, y, m, sel);
                let recs: Vec<J> = det.iter().map(|r| J::Array(A::detail_record(r, cal))).collect();
                assert_same(&J::Array(recs), &w["records"], &format!("{tag} detail {key}"));
                let sh = A::shift_daily(&det, cal);
                for k in 0..3 {
                    assert_same(&json!({"weight": sh.weight[k], "count": sh.count[k]}), &w["shift"][&(k + 1).to_string()],
                                &format!("{tag} shift {key} {}", k + 1));
                }
                let (tw, tc, tname) = A::selected_total(&mat, &names, sel);
                assert_same(&json!([tw, tc, tname]), &w["total"], &format!("{tag} total {key}"));
                let note = if cal == TAIYO { "太陽暦では直を出しません（旧ツールと同じ）" } else { "" };
                let ch = charts::month_charts(&format!("{tname}　日別"), &tw, &tc, &sh.weight, &sh.count,
                                              charts::days_in_month(y, m), y, m, cal == GENBA, note);
                assert_same(&ch, &w["charts"], &format!("{tag} charts {key}"));
            }
            let (hits, total) = A::hit_counts(&rows, cal, y, m);
            let mut hj = serde_json::Map::new();
            for k in 1..=15 {
                hj.insert(k.to_string(), json!(hits[&k]));
            }
            hj.insert("all".into(), json!(total));
            assert_same(&J::Object(hj), &want["hits"], &format!("{tag} hits"));
            let ym = A::year_matrix(&rows, &names, cal, 2022);
            assert_same(&ym, &want["year"], &format!("{tag} year"));
            let yc = charts::year_charts(2022, ym["months"].as_array().unwrap(), ym["groups"].as_array().unwrap());
            assert_same(&yc, &want["year_charts"], &format!("{tag} year_charts"));
        }
    }
}
