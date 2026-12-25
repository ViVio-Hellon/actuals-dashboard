//! 集計（旧 月集計・年集計・ｸﾞﾗﾌ シートの式とクリック動作。Python 版 aggregate.py の移植）。
//!
//! 旧シートの SUMIFS と同じ条件で数える。グループ名が空の行は、旧シートと同じく表示も合計もしない。
//! 返す形は Python 版と同じ JSON（画面の API がそのまま返す）。
use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Value as J};

use super::columns as C;
use super::conditions::ConditionSet;
use super::engine::{classify, compute_lot, Lot, Raw};
use super::value::Value;
use super::vba::format_fixed;

pub const GROUP_MAX: usize = 15;

#[derive(Clone, Debug)]
pub struct Row {
    pub lot: Lot,
    /// 自動判定（None = 未分類）
    pub auto: Option<usize>,
    /// 手動訂正（None = なし、0 = 集計しない）
    pub override_: Option<i64>,
    pub simul: Option<String>,
}

impl Row {
    /// 旧 修正!C = IF(A="", B, A)。未分類は 0
    pub fn final_group(&self) -> i64 {
        if let Some(o) = self.override_ {
            return o;
        }
        self.auto.map(|g| g as i64).unwrap_or(0)
    }
}

/// Python の round(x, 6)
pub fn round6(x: f64) -> f64 {
    format!("{:.6}", x).parse().unwrap_or(x)
}

fn add(a: f64, b: Option<f64>) -> f64 {
    match b {
        Some(b) => a + b,
        None => a,
    }
}

fn in_group(g: i64) -> Option<usize> {
    if (1..=GROUP_MAX as i64).contains(&g) { Some(g as usize) } else { None }
}

fn fsum(xs: impl IntoIterator<Item = f64>) -> f64 {
    xs.into_iter().fold(0.0, |a, b| a + b)
}

pub fn month_matrix(rows: &[Row], names: &[String], cal: &str, year: i32, month: i32) -> J {
    let mut w = vec![vec![0.0f64; 31]; GROUP_MAX + 1];
    let mut c = vec![vec![0i64; 31]; GROUP_MAX + 1];
    for r in rows {
        let (y, m, d) = r.lot.ymd(cal);
        let (Some(y), Some(m), Some(d)) = (y, m, d) else { continue };
        if y != year || m != month || !(1..=31).contains(&d) {
            continue;
        }
        if let Some(g) = in_group(r.final_group()) {
            let i = (d - 1) as usize;
            w[g][i] = add(w[g][i], r.lot.weight);
            if let Some(n) = r.lot.count {
                c[g][i] += n;
            }
        }
    }
    let mut groups = Vec::new();
    let mut named_idx = Vec::new();
    for g in 1..=GROUP_MAX {
        let name = names.get(g - 1).cloned().unwrap_or_default();
        let named = !name.is_empty();
        if named {
            named_idx.push(g);
        }
        groups.push(json!({
            "no": g, "name": name, "named": named,
            "weight": if named { json!(w[g]) } else { J::Null },
            "count": if named { json!(c[g]) } else { J::Null },
            "weight_total": if named { json!(round6(fsum(w[g].iter().copied()))) } else { J::Null },
            "count_total": if named { json!(c[g].iter().sum::<i64>()) } else { J::Null },
        }));
    }
    let day_w: Vec<f64> = (0..31).map(|i| round6(fsum(named_idx.iter().map(|&g| w[g][i])))).collect();
    let day_c: Vec<i64> = (0..31).map(|i| named_idx.iter().map(|&g| c[g][i]).sum()).collect();
    json!({
        "days": (1..=31).collect::<Vec<i32>>(), "groups": groups, "day_weight": day_w, "day_count": day_c,
        "weight_total": round6(fsum(day_w.iter().copied())), "count_total": day_c.iter().sum::<i64>(),
    })
}

/// 選ぶグループ（全部 = None）
pub fn detail_rows<'a>(rows: &'a [Row], cal: &str, year: i32, month: i32, sel: Option<i64>) -> Vec<&'a Row> {
    rows.iter()
        .filter(|r| {
            let g = r.final_group();
            if g == 0 {
                return false;
            }
            if let Some(s) = sel {
                if g != s {
                    return false;
                }
            }
            if !r.lot.shape10 {
                return false;
            }
            let (y, m, _) = r.lot.ymd(cal);
            m == Some(month) && y == Some(year)
        })
        .collect()
}

pub struct ShiftDaily {
    pub weight: [Vec<f64>; 3],
    pub count: [Vec<i64>; 3],
}

/// 旧 ｸﾞﾗﾌ!J〜O。明細を日・直で足す。太陽暦では直が無いので 0
pub fn shift_daily(detail: &[&Row], cal: &str) -> ShiftDaily {
    let mut out = ShiftDaily { weight: [vec![0.0; 31], vec![0.0; 31], vec![0.0; 31]], count: [vec![0; 31], vec![0; 31], vec![0; 31]] };
    for r in detail {
        let Some(s) = r.lot.shift(cal) else { continue };
        let (_, _, d) = r.lot.ymd(cal);
        let Some(d) = d else { continue };
        if !(1..=3).contains(&s) || !(1..=31).contains(&d) {
            continue;
        }
        let (k, i) = ((s - 1) as usize, (d - 1) as usize);
        out.weight[k][i] = add(out.weight[k][i], r.lot.weight);
        if let Some(n) = r.lot.count {
            out.count[k][i] += n;
        }
    }
    out
}

/// 旧 ｸﾞﾗﾌ!H/I。選んだグループの名前で月集計の行を引く。全部・名前が空・見つからない時は合計の行
pub fn selected_total(matrix: &J, names: &[String], sel: Option<i64>) -> (Vec<f64>, Vec<i64>, String) {
    let vf = |j: &J| j.as_array().map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect()).unwrap_or_default();
    let vi = |j: &J| j.as_array().map(|a| a.iter().map(|x| x.as_i64().unwrap_or(0)).collect()).unwrap_or_default();
    if let Some(s) = sel {
        let name = if s > 0 && (s as usize) <= names.len() { names[s as usize - 1].clone() } else { String::new() };
        if !name.is_empty() {
            for gr in matrix["groups"].as_array().unwrap() {
                if gr["named"].as_bool() == Some(true) && gr["name"].as_str() == Some(&name) {
                    return (vf(&gr["weight"]), vi(&gr["count"]), name);
                }
            }
        }
    }
    (vf(&matrix["day_weight"]), vi(&matrix["day_count"]), "全グループ合計".into())
}

/// グループごとの明細の件数（キー 1〜15 と全部 = 0）
pub fn hit_counts(rows: &[Row], cal: &str, year: i32, month: i32) -> (HashMap<usize, i64>, i64) {
    let mut counts: HashMap<usize, i64> = (1..=GROUP_MAX).map(|g| (g, 0)).collect();
    let mut total = 0;
    for r in rows {
        let g = r.final_group();
        if g == 0 || !r.lot.shape10 {
            continue;
        }
        let (y, m, _) = r.lot.ymd(cal);
        if y != Some(year) || m != Some(month) {
            continue;
        }
        total += 1;
        if let Some(gi) = in_group(g) {
            *counts.get_mut(&gi).unwrap() += 1;
        }
    }
    (counts, total)
}

pub const DETAIL_HEADERS: [&str; 25] = [
    "集計用", "月", "日", "直", "ﾛｯﾄ番号", "検査番号", "ｵｰﾀﾞｰ番号", "用途ｺｰﾄﾞ", "製造材質", "製造調質", "製造板厚", "製造板幅",
    "製造板丈", "製品単重", "ｵｰﾀﾞｰ材質", "ｵｰﾀﾞｰ調質", "ｵｰﾀﾞｰ板厚", "ｵｰﾀﾞｰ板幅", "ｵｰﾀﾞｰ板丈", "VC", "表VC", "裏VC", "同時VC", "重量",
    "枚数",
];

/// 表示用（空は ""、日時は yyyy/mm/dd hh:mm:ss）
pub fn disp(v: &Value) -> J {
    match v {
        Value::Empty => json!(""),
        Value::Date(d) => json!(d.format("%Y/%m/%d %H:%M:%S").to_string()),
        other => other.to_json(),
    }
}

fn opt_i(v: Option<i32>) -> J {
    v.map(|x| json!(x)).unwrap_or(J::Null)
}

/// 旧 ｸﾞﾗﾌ!W〜AU の 1 行（寸法は旧 VBA と同じ桁で表示）
pub fn detail_record(r: &Row, cal: &str) -> Vec<J> {
    let g = |c: &str| r.lot.get(c);
    let (_, m, d) = r.lot.ymd(cal);
    vec![
        json!(r.final_group()), opt_i(m), opt_i(d),
        r.lot.shift(cal).map(|s| json!(s)).unwrap_or(json!("")),
        json!(r.lot.lot), disp(g(C::INSP)), disp(g(C::ORDER)), disp(g(C::USE)),
        disp(g(C::M_MAT)), disp(g(C::M_TMP)), json!(format_fixed(g(C::M_T), 3)), json!(format_fixed(g(C::M_W), 2)),
        json!(format_fixed(g(C::M_L), 2)), json!(format_fixed(&Value::Float(r.lot.unit_w), 2)),
        disp(g(C::O_MAT)), disp(g(C::O_TMP)), json!(format_fixed(g(C::O_T), 3)), json!(format_fixed(g(C::O_W), 2)),
        json!(format_fixed(g(C::O_L), 2)), disp(g(C::VC)), disp(g(C::FACE_VC)), disp(g(C::BACK_VC)),
        json!(r.simul.clone().unwrap_or_default()), disp(g(C::WEIGHT)),
        r.lot.count.map(|n| json!(n)).unwrap_or(json!("")),
    ]
}

/// 年度（4/1〜翌 3/31）の日付
pub fn fiscal_days(fy: i32) -> Vec<NaiveDate> {
    let d0 = NaiveDate::from_ymd_opt(fy, 4, 1).unwrap();
    let d1 = NaiveDate::from_ymd_opt(fy + 1, 3, 31).unwrap();
    d0.iter_days().take_while(|d| *d <= d1).collect()
}

pub fn year_matrix(rows: &[Row], names: &[String], cal: &str, fy: i32) -> J {
    let days = fiscal_days(fy);
    let index: HashMap<(i32, i32, i32), usize> =
        days.iter().enumerate().map(|(i, d)| ((d.year(), d.month() as i32, d.day() as i32), i)).collect();
    let n = days.len();
    let mut w = vec![vec![0.0f64; n]; GROUP_MAX + 1];
    let mut c = vec![vec![0i64; n]; GROUP_MAX + 1];
    for r in rows {
        let (y, m, d) = r.lot.ymd(cal);
        let (Some(y), Some(m), Some(d)) = (y, m, d) else { continue };
        let Some(&i) = index.get(&(y, m, d)) else { continue };
        let Some(g) = in_group(r.final_group()) else { continue };
        w[g][i] = add(w[g][i], r.lot.weight);
        if let Some(k) = r.lot.count {
            c[g][i] += k;
        }
    }
    let named: Vec<usize> = (1..=GROUP_MAX).filter(|&g| names.get(g - 1).map(|s| !s.is_empty()).unwrap_or(false)).collect();
    let lines: Vec<J> = days
        .iter()
        .enumerate()
        .map(|(i, d)| {
            json!({"date": d.format("%Y-%m-%d").to_string(),
                   "weight": named.iter().map(|&g| w[g][i]).collect::<Vec<_>>(),
                   "count": named.iter().map(|&g| c[g][i]).collect::<Vec<_>>(),
                   "weight_total": round6(fsum(named.iter().map(|&g| w[g][i]))),
                   "count_total": named.iter().map(|&g| c[g][i]).sum::<i64>()})
        })
        .collect();
    let mut months = Vec::new();
    for k in 0..12 {
        let (y, m) = if k < 9 { (fy, 4 + k) } else { (fy + 1, k - 8) };
        let idx: Vec<usize> = days.iter().enumerate().filter(|(_, d)| d.year() == y && d.month() as i32 == m).map(|(i, _)| i).collect();
        months.push(json!({
            "year": y, "month": m,
            "weight": named.iter().map(|&g| round6(fsum(idx.iter().map(|&i| w[g][i])))).collect::<Vec<_>>(),
            "count": named.iter().map(|&g| idx.iter().map(|&i| c[g][i]).sum::<i64>()).collect::<Vec<_>>(),
            "weight_total": round6(fsum(named.iter().flat_map(|&g| idx.iter().map(move |&i| (g, i))).map(|(g, i)| w[g][i]))),
            "count_total": named.iter().flat_map(|&g| idx.iter().map(move |&i| (g, i))).map(|(g, i)| c[g][i]).sum::<i64>(),
        }));
    }
    let wt = round6(fsum(lines.iter().map(|x| x["weight_total"].as_f64().unwrap())));
    let ct: i64 = lines.iter().map(|x| x["count_total"].as_i64().unwrap()).sum();
    json!({
        "fy": fy, "groups": named.iter().map(|&g| json!({"no": g, "name": names[g - 1]})).collect::<Vec<_>>(),
        "days": lines, "months": months, "weight_total": wt, "count_total": ct,
    })
}

/// 元の行 → 計算・判定・手動訂正を当てた行
pub fn make_rows(raw_rows: &[Raw], cs: &ConditionSet, overrides: &HashMap<String, i64>) -> Vec<Row> {
    raw_rows
        .iter()
        .map(|raw| {
            let lot = compute_lot(raw);
            let j = classify(&lot, cs, false);
            let ov = overrides.get(&lot.lot).copied();
            Row { lot, auto: j.group, override_: ov, simul: j.simul }
        })
        .collect()
}
