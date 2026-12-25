//! 判定・計算の境界値と例外ケース、見る順番、設備仕様、グラフの決まり（Python 版 tests/test_engine.py・
//! test_condition_order.py の前半・test_equipment_spec.py・test_charts.py を 1 件ずつ移したもの）。
use std::collections::HashMap;

use actuals::core::aggregate as A;
use actuals::core::charts as CH;
use actuals::core::columns as C;
use actuals::core::conditions::{self as K, empty_row, normalize_row, parse_cell, validate, ConditionSet};
use actuals::core::engine::{classify, compute_lot, mat_match, Lot, Raw, GENBA, TAIYO};
use actuals::core::value::Value;
use actuals::core::vba::{excel_value, format_fixed, parse_datetime_str, variant_cmp, vba_round, vba_val};
use serde_json::{json, Value as J};

fn t(s: &str) -> Value {
    Value::text(s)
}
fn i(n: i64) -> Value {
    Value::Int(n)
}
fn f(x: f64) -> Value {
    Value::Float(x)
}

fn base_raw() -> Raw {
    let mut r = Raw::new();
    for (k, v) in [
        (C::LOT, t("T1")), (C::INSP, t("I")), (C::ORDER, i(1)), (C::USE, t("U")), (C::O_MAT, t("52S")),
        (C::O_TMP, t("H32")), (C::O_T, i(5)), (C::O_W, i(1000)), (C::O_L, i(2000)), (C::M_MAT, t("52S")),
        (C::M_TMP, t("H32")), (C::M_T, i(5)), (C::M_W, i(1000)), (C::M_L, i(2000)), (C::SHAPE, i(10)), (C::VC, i(0)),
        (C::KURA_DATE, t("2022-06-01 00:00:00")), (C::WEIGHT, i(1000)), (C::SG, f(2.7)), (C::UNIT_W, i(27)),
        (C::COURSE, t("HOT")), (C::BOX_END, t("2022-06-01 10:00:00")), (C::BOX_DATE, t("2022-06-01 10:00:00")),
    ] {
        r.insert(k.to_string(), v);
    }
    r
}

fn raw_with(kw: &[(&str, Value)]) -> Raw {
    let mut r = base_raw();
    for (k, v) in kw {
        r.insert(k.to_string(), v.clone());
    }
    r
}

fn lot(kw: &[(&str, Value)]) -> Lot {
    compute_lot(&raw_with(kw))
}

/// 1 行目だけ条件のある表（他は空）
fn one_rule(kw: &[(&str, Value)]) -> ConditionSet {
    let mut r = empty_row();
    r.set("name", t("G1"));
    for k in ["mat", "t_min", "t_max", "w_min", "w_max", "l_min", "l_gt", "l_max", "wt_max"] {
        r.set(k, t("*"));
    }
    for (k, v) in kw {
        r.set(k, v.clone());
    }
    let mut cs = ConditionSet::from_json(&json!({"rows": []}));
    cs.rows[0] = r;
    cs
}

fn g(l: &Lot, cs: &ConditionSet) -> Option<usize> {
    classify(l, cs, false).group
}

// ---------------------------------------------------------------- VbaCompat
#[test]
fn test_val() {
    assert_eq!(vba_val(&t("12.5mm")), 12.5);
    assert_eq!(vba_val(&t(" 1 2 ")), 12.0);
    assert_eq!(vba_val(&t("H14")), 0.0);
    assert_eq!(vba_val(&Value::Empty), 0.0);
    assert_eq!(vba_val(&t("1e3")), 1000.0);
    assert_eq!(vba_val(&Value::Date(parse_datetime_str("2022-06-01 15:00:00").unwrap())), 2022.0);
}

#[test]
fn test_round_half_up_like_format() {
    assert_eq!(vba_round(1.005, 2), 1.01);
    assert_eq!(vba_round(2.5, 0), 3.0);
    assert_eq!(vba_round(0.125, 2), 0.13);
    assert_eq!(format_fixed(&i(100), 3), "100.000");
}

#[test]
fn test_variant_compare() {
    assert_eq!(variant_cmp(&Value::Empty, &i(0)), 0);
    assert_eq!(variant_cmp(&Value::Empty, &t("")), 0);
    assert_eq!(variant_cmp(&i(5), &t("*")), -1);
    assert_eq!(variant_cmp(&t("a"), &t("A")), 1);
}

#[test]
fn test_excel_value() {
    assert_eq!(excel_value(&t("01")), i(1));
    assert_eq!(excel_value(&t("5083")), i(5083));
    assert_eq!(excel_value(&t("2,500")), i(2500));
    assert_eq!(excel_value(&t("52S")), t("52S"));
    assert_eq!(excel_value(&t("2022/6/1 7:05")), Value::Date(parse_datetime_str("2022-06-01 07:05:00").unwrap()));
    assert_eq!(excel_value(&t("")), Value::Empty);
}

// ---------------------------------------------------------------- Calculations
#[test]
fn test_unit_weight_and_count() {
    let x = lot(&[(C::M_T, i(3)), (C::M_W, i(1250)), (C::M_L, i(2500)), (C::SG, f(2.68)), (C::WEIGHT, f(4754.4))]);
    assert_eq!(x.unit_w, 25.13);
    assert_eq!(x.count, Some(189));
}

#[test]
fn test_zero_specific_gravity() {
    let x = lot(&[(C::SG, Value::Empty)]);
    assert_eq!(x.unit_w, 0.0);
    assert_eq!(x.count, None);
}

#[test]
fn test_shift_boundaries() {
    for (tm, expect) in [("06:59:59", 3), ("07:00:00", 1), ("14:59:59", 1), ("15:00:00", 2), ("22:59:59", 2),
                         ("23:00:00", 3), ("00:00:00", 3)] {
        assert_eq!(lot(&[(C::BOX_DATE, t(&format!("2022-06-01 {tm}")))]).choku, expect, "{tm}");
    }
}

#[test]
fn test_calendar_dates() {
    let x = lot(&[(C::BOX_DATE, t("2022-07-01 01:00:00")), (C::KURA_DATE, t("2022-06-30 00:00:00"))]);
    assert_eq!(x.ymd(GENBA), (Some(2022), Some(7), Some(1)));
    assert_eq!(x.ymd(TAIYO), (Some(2022), Some(6), Some(30)));
    assert_eq!(x.shift(TAIYO), None);
}

#[test]
fn test_plate_detection() {
    assert!(lot(&[(C::SHAPE, i(10))]).is_plate);
    assert!(!lot(&[(C::SHAPE, i(30)), (C::M_L, i(0))]).is_plate);
    assert!(lot(&[(C::SHAPE, i(30)), (C::M_L, i(100))]).is_plate);
}

// ---------------------------------------------------------------- Classification
#[test]
fn test_min_max_inclusive() {
    let cs = one_rule(&[("t_min", i(5)), ("t_max", i(5))]);
    assert_eq!(g(&lot(&[(C::O_T, i(5))]), &cs), Some(1));
    assert_eq!(g(&lot(&[(C::O_T, f(5.0001))]), &cs), None);
}

#[test]
fn test_length_strict_min() {
    let cs = one_rule(&[("l_gt", i(2000))]);
    assert_eq!(g(&lot(&[(C::O_L, i(2000))]), &cs), None);
    assert_eq!(g(&lot(&[(C::O_L, f(2000.5))]), &cs), Some(1));
}

#[test]
fn test_unit_weight_max_uses_rounded_value() {
    let kw = [(C::M_T, i(3)), (C::M_W, i(1250)), (C::M_L, i(2500)), (C::SG, f(2.68))];
    assert_eq!(g(&lot(&kw), &one_rule(&[("wt_max", f(25.13))])), Some(1));
    assert_eq!(g(&lot(&kw), &one_rule(&[("wt_max", f(25.12))])), None);
}

#[test]
fn test_blank_threshold_is_zero() {
    assert_eq!(g(&lot(&[]), &one_rule(&[("t_max", Value::Empty)])), None);
    assert_eq!(g(&lot(&[]), &one_rule(&[("t_min", Value::Empty)])), Some(1));
}

#[test]
fn test_basis_switch() {
    let mut cs = one_rule(&[("t_min", i(6))]);
    let x = lot(&[(C::O_T, i(5)), (C::M_T, i(6))]);
    assert_eq!(g(&x, &cs), None);
    cs.basis_main = "製造".into();
    assert_eq!(g(&x, &cs), Some(1));
}

fn dims3() -> Vec<(&'static str, Value)> {
    vec![(C::O_T, i(3)), (C::O_W, i(1000)), (C::O_L, i(2000)), (C::M_T, i(3)), (C::M_W, i(1000)), (C::M_L, i(2000))]
}

#[test]
fn test_vc_row_overrides_first_match() {
    let cs = K::default_conditions();
    let with = |vc: Value| {
        let mut kw = dims3();
        kw.push((C::VC, vc));
        lot(&kw)
    };
    assert_eq!(g(&with(i(1)), &cs), Some(11));
    assert_eq!(g(&with(i(0)), &cs), Some(1));
    assert_eq!(g(&with(t("01")), &cs), Some(11));
}

#[test]
fn test_simultaneous_vc_blocks_vc_override() {
    let cs = K::default_conditions();
    let mut kw = dims3();
    kw.extend([(C::VC, i(1)), (C::COURSE, t("HOT LS4 VC KEN")), (C::FACE_VC, t("B535")), (C::BACK_VC, t(""))]);
    let j = classify(&lot(&kw), &cs, false);
    assert_eq!((j.group, j.simul.as_deref()), (Some(1), Some("L")));
    let mut kw2 = kw.clone();
    kw2.extend([(C::COURSE, t("FS4 VC")), (C::FACE_VC, t("AL-200"))]);
    let j2 = classify(&lot(&kw2), &cs, false);
    assert_eq!((j2.group, j2.simul.as_deref()), (Some(1), Some("F")));
    let mut kw3 = kw.clone();
    kw3.push((C::BACK_VC, t("X")));
    let j3 = classify(&lot(&kw3), &cs, false);
    assert_eq!((j3.group, j3.simul), (Some(11), None));
}

#[test]
fn test_simultaneous_vc_absent_columns() {
    let cs = K::default_conditions();
    let j = classify(&lot(&[(C::O_T, i(3)), (C::M_T, i(3)), (C::VC, i(1)), (C::COURSE, t("LS4 VC"))]), &cs, false);
    assert_eq!(j.simul, None);
}

#[test]
fn test_not_condition_rules() {
    let cs = K::default_conditions();
    let kw = [(C::O_T, i(3)), (C::O_W, i(1250)), (C::O_L, i(2500)), (C::M_T, i(3)), (C::M_W, i(1250)), (C::M_L, i(2500)),
              (C::SG, f(2.68))];
    assert_eq!(g(&lot(&kw), &cs), Some(6));
    assert_eq!(g(&lot(&kw), &cs.vba_compatible()), None);
}

#[test]
fn test_not_material_compares_material() {
    let cs = K::default_conditions();
    let kw = [(C::O_MAT, t("1070")), (C::O_TMP, t("H14")), (C::O_T, i(10)), (C::O_W, i(1000)), (C::O_L, i(50)),
              (C::M_MAT, t("1070")), (C::M_T, i(10)), (C::M_W, i(1000)), (C::M_L, i(50))];
    assert_ne!(g(&lot(&kw), &cs), Some(9));
    assert_eq!(g(&lot(&kw), &cs.vba_compatible()), Some(9));
}

#[test]
fn test_not_plate_is_skipped() {
    assert_eq!(g(&lot(&[(C::SHAPE, i(30)), (C::M_L, i(0))]), &one_rule(&[])), None);
}

#[test]
fn test_trace_records_each_row() {
    let j = classify(&lot(&[]), &K::default_conditions(), true);
    let tr = j.trace.unwrap();
    assert!(!tr.is_empty());
    assert!(tr[0].get("result").is_some());
}

// ---------------------------------------------------------------- Aggregation
fn ov(pairs: &[(&str, i64)]) -> HashMap<String, i64> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

#[test]
fn test_override_and_unnamed_group() {
    let cs = K::default_conditions();
    let rows = A::make_rows(&[raw_with(&[(C::LOT, t("A"))]), raw_with(&[(C::LOT, t("B"))])], &cs, &ov(&[("B", 15)]));
    let m = A::month_matrix(&rows, &cs.names(), GENBA, 2022, 6);
    assert_eq!(m["weight_total"].as_f64().unwrap(), 1000.0);
    assert!(m["groups"][14]["weight"].is_null());
}

#[test]
fn test_override_zero_excludes() {
    let cs = K::default_conditions();
    let rows = A::make_rows(&[base_raw()], &cs, &ov(&[("T1", 0)]));
    assert_eq!(A::month_matrix(&rows, &cs.names(), GENBA, 2022, 6)["weight_total"].as_f64().unwrap(), 0.0);
    assert!(A::detail_rows(&rows, GENBA, 2022, 6, None).is_empty());
}

#[test]
fn test_detail_filters_year() {
    let cs = K::default_conditions();
    let rows = A::make_rows(&[base_raw(), raw_with(&[(C::LOT, t("T2")), (C::BOX_DATE, t("2021-06-01 10:00:00"))])], &cs,
                            &HashMap::new());
    let d: Vec<&str> = A::detail_rows(&rows, GENBA, 2022, 6, None).iter().map(|r| r.lot.lot.as_str()).collect();
    assert_eq!(d, vec!["T1"]);
}

#[test]
fn test_fiscal_year() {
    let cs = K::default_conditions();
    let rows = A::make_rows(&[raw_with(&[(C::BOX_DATE, t("2023-03-31 10:00:00"))])], &cs, &HashMap::new());
    let y = A::year_matrix(&rows, &cs.names(), GENBA, 2022);
    assert_eq!(y["days"].as_array().unwrap().len(), 365);
    assert_eq!(y["months"][11]["weight_total"].as_f64().unwrap(), 1000.0);
}

// ---------------------------------------------------------------- ConditionInput
#[test]
fn test_parse_cell() {
    assert_eq!(parse_cell("num", &json!("１２.５")), f(12.5));
    assert_eq!(parse_cell("num", &json!("＊")), t("*"));
    assert_eq!(parse_cell("num", &json!(" ")), Value::Empty);
    assert_eq!(parse_cell("mat", &json!("1070")), i(1070));
    assert_eq!(parse_cell("mat", &json!("52S")), t("52S"));
}

#[test]
fn test_validate() {
    let mut cs = K::default_conditions();
    assert!(validate(&cs).is_empty());
    cs.rows[0].set("t_min", t("abc"));
    cs.rows[1].set("vc", t("x"));
    assert_eq!(validate(&cs).len(), 2);
}

// ---------------------------------------------------------------- 見る順番（test_condition_order の前半）
fn golden_lots() -> Vec<Lot> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/golden_202206.json");
    let gj: J = serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
    gj["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            let raw: Raw = r
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    let x = Value::from_json(v);
                    (k.clone(), if x.is_empty() { t("") } else { Value::Text(x.py_str()) })
                })
                .collect();
            compute_lot(&raw)
        })
        .collect()
}

#[test]
fn test_default_order_and_roundtrip() {
    let cs = K::vba_sheet_conditions();
    assert_eq!(cs.order, (1..=15).collect::<Vec<_>>());
    let mut d = cs.to_json();
    d["order"] = json!([3, 1, 2]);
    assert_eq!(&ConditionSet::from_json(&d).order[..4], &[3, 1, 2, 4]);
    d["order"] = json!(["x", 99, 2, 2]);
    assert_eq!(&ConditionSet::from_json(&d).order[..3], &[2, 1, 3]);
    assert_eq!(ConditionSet::from_json(&json!({"rows": []})).order, (1..=15).collect::<Vec<_>>());
}

#[test]
fn test_order_changes_priority_but_not_numbers() {
    let cs = K::vba_sheet_conditions();
    let lots = golden_lots();
    let base: Vec<_> = lots.iter().map(|x| g(x, &cs)).collect();
    let mut d = cs.to_json();
    let mut order = vec![9];
    order.extend((1..=15).filter(|&n| n != 9));
    d["order"] = json!(order);
    let moved = ConditionSet::from_json(&d);
    let after: Vec<_> = lots.iter().map(|x| g(x, &moved)).collect();
    assert!(after.iter().zip(&base).any(|(a, b)| *a == Some(9) && *b == Some(1)));
    assert!(after.iter().all(|a| a.map(|x| (1..=15).contains(&x)).unwrap_or(true)));
    let tr = classify(&lots[0], &moved, true).trace.unwrap();
    assert_eq!((tr[0]["rank"].as_i64(), tr[0]["row"].as_i64()), (Some(1), Some(9)));
}

// ---------------------------------------------------------------- 設備仕様
fn row_by_name<'a>(cs: &'a ConditionSet, name: &str) -> &'a K::CondRow {
    cs.rows.iter().find(|r| r.name() == name).unwrap()
}

fn nums(r: &K::CondRow, keys: &[&str]) -> Vec<f64> {
    keys.iter().map(|k| r.get(k).as_f64().unwrap()).collect()
}

#[test]
fn test_values_from_table() {
    let cs = K::default_conditions();
    assert!(validate(&cs).is_empty());
    assert_eq!(nums(row_by_name(&cs, "SVC"), &["t_min", "t_max", "w_min", "w_max", "l_min", "l_max", "wt_min", "wt_max"]),
               vec![0.6, 4.0, 400.0, 1250.0, 830.0, 2500.0, 0.0, 30.0]);
    assert_eq!(nums(row_by_name(&cs, "HVC"), &["t_min", "t_max", "w_min", "w_max", "l_min", "l_max", "wt_max"]),
               vec![8.0, 200.0, 800.0, 1900.0, 1300.0, 3500.0, 2000.0]);
    assert_eq!(nums(row_by_name(&cs, "ﾄｯﾄ"), &["t_min", "t_max", "w_min", "w_max", "l_min", "l_max", "wt_max"]),
               vec![0.1, 5.0, 840.0, 1650.0, 2440.0, 4100.0, 80.0]);
    assert_eq!(nums(row_by_name(&cs, "LVC"), &["t_min", "t_max", "w_min", "w_max", "l_min", "l_max", "wt_max"]),
               vec![1.0, 20.0, 730.0, 1740.0, 1500.0, 5000.0, 265.0]);
    for n in ["SVC", "LVC", "HVC"] {
        assert!(row_by_name(&cs, n).get("vc").is_star());
    }
    assert!(row_by_name(&cs, "ﾄｯﾄ").get("vc").is_empty());
    let nos: Vec<usize> = K::equipment_spec().iter().map(|x| x.0).collect();
    assert_eq!(nos, vec![6, 11, 12, 13]);
}

#[test]
fn test_lvc_thin_special_materials() {
    let cs = K::default_conditions();
    let l = |mat: &str, th: f64| {
        lot(&[(C::VC, i(1)), (C::O_T, f(th)), (C::O_W, i(1000)), (C::O_L, i(3000)), (C::M_T, f(th)), (C::M_W, i(1000)),
              (C::M_L, i(3000)), (C::M_MAT, t(mat)), (C::O_MAT, t(mat))])
    };
    assert_eq!(g(&l("5052", 1.2), &cs), Some(12));
    assert_ne!(g(&l("1070", 1.2), &cs), Some(12));
    assert_ne!(g(&l("3N99", 1.2), &cs), Some(12));
    assert_eq!(g(&l("1070", 1.5), &cs), Some(12));
}

#[test]
fn test_mat_list_and_prefix() {
    assert!(mat_match(&t("-99*,3N*,1070"), &t("-99A")));
    assert!(mat_match(&t("-99*,3N*,1070"), &i(1070)));
    assert!(!mat_match(&t("-99*,3N*,1070"), &t("10700")));
    assert!(mat_match(&t("*"), &t("x")));
    assert!(mat_match(&t("3SR"), &t("3SR")));
}

#[test]
fn test_new_columns_blank_means_no_condition() {
    let r = normalize_row(&json!({"name": "x"}));
    assert!(r.get("mmat").is_star() && r.get("wt_min").is_star() && r.get("t_lt").is_star());
    assert!(r.get("t_max").is_empty());
    assert!(empty_row().get("not_t_lt").is_star());
    let old = ConditionSet::from_json(&json!({"rows": [{"name": "a", "mat": "*"}]}));
    assert!(old.rows[0].get("l_lt").is_star());
}

// ---------------------------------------------------------------- グラフ（test_charts）
struct Sh {
    w: [Vec<f64>; 3],
    c: [Vec<i64>; 3],
}

fn setup() -> (Sh, Vec<f64>, Vec<i64>) {
    let mut w = [vec![0.0; 31], vec![0.0; 31], vec![0.0; 31]];
    w[0][0] = 10.0;
    w[1][0] = 20.0;
    w[2][0] = 30.0;
    w[0][2] = 5.0;
    let total: Vec<f64> = (0..31).map(|d| w[0][d] + w[1][d] + w[2][d]).collect();
    let mut counts = vec![0; 31];
    counts[0] = 7;
    (Sh { w, c: [vec![0; 31], vec![0; 31], vec![0; 31]] }, total, counts)
}

fn mc(total: &[f64], counts: &[i64], sh: &Sh, with_shift: bool) -> J {
    CH::month_charts("全", total, counts, &sh.w, &sh.c, 30, 2022, 6, with_shift, "")
}

fn items(p: &J) -> &Vec<J> {
    p["items"].as_array().unwrap()
}

fn s(j: &J) -> &str {
    j.as_str().unwrap_or("")
}

#[test]
fn test_total_is_stacked_by_shift_in_excel_colors() {
    let (sh, total, counts) = setup();
    let p = &mc(&total, &counts, &sh, true)["total"];
    assert_eq!(p["stacked"], json!(true));
    let leg: Vec<(String, String, String)> = p["legend"].as_array().unwrap().iter()
        .map(|g| (s(&g["label"]).into(), s(&g["mark"]).into(), s(&g["shape"]).into())).collect();
    let want: Vec<(String, String, String)> = [("1直", "shift-1", "bar"), ("2直", "shift-2", "bar"), ("3直", "shift-3", "bar"), ("枚数", "count", "line")]
        .iter().map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())).collect();
    assert_eq!(leg, want);
    let day1: Vec<&J> = items(p).iter()
        .filter(|it| s(&it["t"]) == "rect" && s(&it["cls"]).contains("bar") && it["x"].as_f64().unwrap() < 80.0).collect();
    let marks: Vec<&str> = day1.iter().map(|it| s(&it["cls"]).split_whitespace().last().unwrap()).collect();
    assert_eq!(marks, vec!["mark-shift-1", "mark-shift-2", "mark-shift-3"]);
    let ys: Vec<f64> = day1.iter().map(|it| it["y"].as_f64().unwrap()).collect();
    let mut sorted = ys.clone();
    sorted.sort_by(|a, b| b.partial_cmp(a).unwrap());
    assert_eq!(ys, sorted);
    let hs: Vec<f64> = day1.iter().map(|it| it["h"].as_f64().unwrap()).collect();
    assert!((hs[2] / hs[0] - 3.0).abs() < 1e-6);
    assert_eq!((p["weight_total"].as_f64().unwrap(), p["count_total"].as_i64().unwrap()), (65.0, 7));
    let tip = items(p).iter().find(|it| s(&it["cls"]) == "hit").unwrap()["tip"].as_str().unwrap();
    assert!(tip.contains("6/1(水)"));
    assert!(tip.contains("1直 10.0 kg・2直 20.0 kg・3直 30.0 kg"));
}

#[test]
fn test_not_stacked_when_no_shift_or_sums_differ() {
    let (sh, total, counts) = setup();
    let taiyo = &mc(&total, &counts, &sh, false)["total"];
    assert_eq!(taiyo["stacked"], json!(false));
    let marks: Vec<&str> = taiyo["legend"].as_array().unwrap().iter().map(|g| s(&g["mark"])).collect();
    assert_eq!(marks, vec!["total", "count"]);
    let mut bad = total.clone();
    bad[0] += 1.0;
    assert_eq!(mc(&bad, &counts, &sh, true)["total"]["stacked"], json!(false));
}

#[test]
fn test_count_line_has_halo_and_marks() {
    let (sh, total, counts) = setup();
    let p = &mc(&total, &counts, &sh, true)["total"];
    let lines: Vec<&str> = items(p).iter().filter(|it| s(&it["t"]) == "polyline").map(|it| s(&it["cls"])).collect();
    assert_eq!(lines, vec!["line line--halo", "line mark-count"]);
    assert_eq!(items(p).iter().filter(|it| s(&it["t"]) == "dot").count(), 30);
}

#[test]
fn test_days_and_sundays() {
    let (sh, total, counts) = setup();
    let p = &mc(&total, &counts, &sh, true)["total"];
    let days: Vec<&str> = items(p).iter().filter(|it| s(&it["t"]) == "text" && s(&it["cls"]).contains("axis--day"))
        .map(|it| s(&it["text"])).collect();
    assert_eq!(days, (1..=30).map(|d| d.to_string()).collect::<Vec<_>>());
    let suns: Vec<&str> = items(p).iter().filter(|it| s(&it["t"]) == "text" && s(&it["cls"]).contains("axis--sun"))
        .map(|it| s(&it["text"])).collect();
    assert_eq!(suns, vec!["5", "12", "19", "26"]);
    assert_eq!(items(p).iter().filter(|it| s(&it["cls"]) == "sun").count(), 4);
}

#[test]
fn test_count_scale_is_per_shift() {
    let (mut sh, total, counts) = setup();
    sh.c[0][0] = 40000;
    sh.c[2][0] = 120;
    let out = mc(&total, &counts, &sh, true);
    let tops: Vec<String> = out["shift"].as_array().unwrap().iter()
        .map(|p| items(p).iter().filter(|it| s(&it["t"]) == "text" && s(&it["cls"]) == "axis axis--count")
            .last().map(|it| s(&it["text"]).to_string()).unwrap()).collect();
    assert_eq!(tops, vec!["40,000枚", "4枚", "120枚"]);
}

#[test]
fn test_shift_charts_share_scale() {
    let (sh, total, counts) = setup();
    let out = mc(&total, &counts, &sh, true);
    let heads: std::collections::HashSet<String> = out["shift"].as_array().unwrap().iter()
        .map(|p| items(p).iter().filter(|it| s(&it["t"]) == "text" && s(&it["cls"]) == "axis")
            .last().map(|it| s(&it["text"]).to_string()).unwrap()).collect();
    assert_eq!(heads.len(), 1);
    let marks: Vec<&str> = out["shift"].as_array().unwrap().iter().map(|p| s(&p["legend"][0]["mark"])).collect();
    assert_eq!(marks, vec!["shift-1", "shift-2", "shift-3"]);
}

fn year_groups() -> Vec<J> {
    (1..=14).map(|n| json!({"no": n, "name": format!("G{n}")})).collect()
}

fn year_months(rows: &HashMap<usize, Vec<f64>>) -> Vec<J> {
    (0..12)
        .map(|k| {
            let (y, m) = if k < 9 { (2022, 4 + k) } else { (2023, k - 8) };
            let w = rows.get(&k).cloned().unwrap_or_else(|| vec![0.0; 14]);
            let c: Vec<i64> = w.iter().map(|x| *x as i64).collect();
            json!({"year": y, "month": m, "weight": w, "count": c})
        })
        .collect()
}

#[test]
fn test_top_nine_get_colors_rest_is_other() {
    let mut w: Vec<f64> = (1..=14).map(|i| (100 * i) as f64).collect();
    w[0] = 0.0;
    let out = CH::year_charts(2022, &year_months(&HashMap::from([(2, w)])), &year_groups());
    let marks: HashMap<i64, String> = out["marks"].as_object().unwrap().iter()
        .map(|(k, v)| (k.parse().unwrap(), v.as_str().unwrap().to_string())).collect();
    assert!(!marks.contains_key(&1));
    let mut top: Vec<i64> = marks.iter().filter(|(_, m)| *m != "cat-10").map(|(n, _)| *n).collect();
    top.sort();
    assert_eq!(top, (6..=14).collect::<Vec<_>>());
    assert_eq!(top.iter().map(|n| marks[n].clone()).collect::<Vec<_>>(), (1..=9).map(|k| format!("cat-{k}")).collect::<Vec<_>>());
    let mut other: Vec<i64> = marks.iter().filter(|(_, m)| *m == "cat-10").map(|(n, _)| *n).collect();
    other.sort();
    assert_eq!(other, vec![2, 3, 4, 5]);
    let leg = out["weight"]["legend"].as_array().unwrap();
    assert_eq!(s(&leg.last().unwrap()["mark"]), "cat-10");
    assert!(s(&leg.last().unwrap()["label"]).starts_with("その他（G2・G3・G4・G5"));
    let a: Vec<&str> = out["count"]["legend"].as_array().unwrap().iter().map(|g| s(&g["mark"])).collect();
    let b: Vec<&str> = leg.iter().map(|g| s(&g["mark"])).collect();
    assert_eq!(a, b);
}

#[test]
fn test_bars_add_up_and_click_target() {
    let mut w = vec![0.0; 14];
    w[0] = 1200.0;
    w[5] = 800.0;
    let mut j = vec![0.0; 14];
    j[0] = 5.0;
    let out = CH::year_charts(2022, &year_months(&HashMap::from([(2, w), (9, j)])), &year_groups());
    let p = &out["weight"];
    assert_eq!(p["total"].as_f64().unwrap(), 2005.0);
    let step = (960.0 - 62.0 - 20.0) / 12.0;
    let june: Vec<&str> = items(p).iter()
        .filter(|it| s(&it["t"]) == "rect" && s(&it["cls"]).contains("bar")
            && ((it["x"].as_f64().unwrap() - 62.0) / step).floor() as i64 == 2)
        .map(|it| s(&it["cls"]).split_whitespace().last().unwrap()).collect();
    assert_eq!(june, vec!["mark-cat-1", "mark-cat-2"]);
    let vals: Vec<&str> = items(p).iter().filter(|it| s(&it["cls"]) == "value").map(|it| s(&it["text"])).collect();
    assert_eq!(vals, vec!["2.0t", "5kg"]);
    let hits: Vec<&J> = items(p).iter().filter(|it| s(&it["cls"]) == "hit").collect();
    assert_eq!(hits.len(), 12);
    assert_eq!(hits[2]["ym"], json!([2022, 6]));
    assert!(s(&hits[2]["tip"]).contains("G1 1,200.0 kg"));
    assert_eq!(hits[9]["ym"], json!([2023, 1]));
    let months: Vec<&str> = items(p).iter().filter(|it| s(&it["t"]) == "text" && s(&it["cls"]).contains("axis--month"))
        .map(|it| s(&it["text"])).collect();
    assert_eq!(months, vec!["4月", "5月", "6月", "7月", "8月", "9月", "10月", "11月", "12月", "1月", "2月", "3月"]);
}

#[test]
fn test_empty_year() {
    let p = CH::year_charts(2030, &year_months(&HashMap::new()), &year_groups());
    assert_eq!(p["weight"]["total"].as_f64().unwrap(), 0.0);
    assert_eq!(p["weight"]["legend"], json!([]));
    assert_eq!(p["marks"], json!({}));
}
