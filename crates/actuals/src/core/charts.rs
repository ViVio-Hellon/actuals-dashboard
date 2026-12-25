//! グラフの描画計画（Python 版 charts.py の移植。座標と色の印はここで決め、画面は描くだけ）。
//!
//! 見た目は all-tools（日報）に合わせる: 直の色は Excel と同じ並び、合計は直ごとに積む、枚数は紫の線、
//! 年の集計は月別 × グループの積み上げ（10 色。多い 9 グループ＋その他）。
use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use serde_json::{json, Map, Value as J};

use super::aggregate::round6;
use super::pyfmt::{fixed_comma, g, g_comma, int_comma};

const W: f64 = 960.0;
const LEFT: f64 = 62.0;
const RIGHT: f64 = 62.0;
const TOP: f64 = 30.0;
const BOTTOM: f64 = 30.0;
const WEEKDAYS: [&str; 7] = ["月", "火", "水", "木", "金", "土", "日"];

fn shift_mark(k: usize) -> &'static str {
    ["shift-1", "shift-2", "shift-3"][k - 1]
}

pub fn nice_max(v: f64, ticks: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let raw = v / ticks;
    let mag = 10f64.powi(raw.log10().floor() as i32);
    for m in [1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 7.5, 8.0, 10.0] {
        if raw <= m * mag {
            return m * mag * ticks;
        }
    }
    10.0 * mag * ticks
}

fn fmt_kg(v: f64) -> String {
    if v >= 1000.0 {
        format!("{}t", g_comma(v / 1000.0))
    } else {
        format!("{}kg", g(v))
    }
}

fn weekday(y: i32, m: i32, d: i32) -> Option<u32> {
    NaiveDate::from_ymd_opt(y, m as u32, d as u32).map(|x| x.weekday().num_days_from_monday())
}

fn day_label(y: i32, m: i32, d: i32) -> String {
    match weekday(y, m, d) {
        Some(w) => format!("{m}/{d}({})", WEEKDAYS[w as usize]),
        None => format!("{m}/{d}"),
    }
}

pub struct Stack<'a> {
    pub name: String,
    pub mark: &'static str,
    pub vals: &'a [f64],
}

pub fn stacks_match(total: &[f64], stacks: &[Stack]) -> bool {
    if stacks.is_empty() {
        return false;
    }
    for (i, t) in total.iter().enumerate() {
        let s: f64 = stacks.iter().map(|st| st.vals.get(i).copied().unwrap_or(0.0)).fold(0.0, |a, b| a + b);
        if (s - t).abs() > 1e-6 * 1f64.max(t.abs()) {
            return false;
        }
    }
    true
}

fn obj(pairs: Vec<(&str, J)>) -> J {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    J::Object(m)
}

fn r1(x: f64) -> f64 {
    format!("{:.1}", x).parse().unwrap_or(x)
}

pub struct BarLine<'a> {
    pub title: String,
    pub weights: &'a [f64],
    pub counts: &'a [i64],
    pub days_in_month: usize,
    pub note: String,
    pub height: f64,
    pub year: i32,
    pub month: i32,
    pub mark: &'static str,
    pub stacks: Vec<Stack<'a>>,
    pub wmax: Option<f64>,
    pub cmax: Option<f64>,
}

/// 重量の棒 + 枚数の線（stacks を渡すと棒を下から積む）
pub fn bar_line(p: BarLine) -> J {
    let (pw, ph) = (W - LEFT - RIGHT, p.height - TOP - BOTTOM);
    let n = 31usize;
    let step = pw / n as f64;
    let base_y = TOP + ph;
    let maxw = p.weights.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let maxc = p.counts.iter().copied().max().unwrap_or(0) as f64;
    let wmax = p.wmax.filter(|x| *x != 0.0).unwrap_or_else(|| nice_max(if p.weights.is_empty() { 0.0 } else { maxw }, 4.0));
    let cmax = p.cmax.filter(|x| *x != 0.0).unwrap_or_else(|| 4f64.max(nice_max(if p.counts.is_empty() { 0.0 } else { maxc }, 4.0)));
    let use_stacks = !p.stacks.is_empty() && stacks_match(p.weights, &p.stacks);
    let stacks: &[Stack] = if use_stacks { &p.stacks } else { &[] };
    let mut items: Vec<J> = Vec::new();
    let (y0, m0) = (p.year, p.month);
    let has_ym = y0 != 0 && m0 != 0;

    if has_ym {
        for i in 0..p.days_in_month {
            if weekday(y0, m0, i as i32 + 1) == Some(6) {
                items.push(obj(vec![("t", json!("rect")), ("x", json!(LEFT + i as f64 * step)), ("y", json!(TOP)),
                                    ("w", json!(step)), ("h", json!(ph)), ("cls", json!("sun"))]));
            }
        }
    }
    for k in 0..5 {
        let y = base_y - ph * k as f64 / 4.0;
        items.push(obj(vec![("t", json!("line")), ("x1", json!(LEFT)), ("y1", json!(y)), ("x2", json!(LEFT + pw)),
                            ("y2", json!(y)), ("cls", json!("grid"))]));
        items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT - 6.0)), ("y", json!(y + 4.0)), ("anchor", json!("end")),
                            ("text", json!(fmt_kg(wmax * k as f64 / 4.0))), ("cls", json!("axis"))]));
        items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT + pw + 6.0)), ("y", json!(y + 4.0)),
                            ("anchor", json!("start")), ("text", json!(format!("{}枚", fixed_comma(cmax * k as f64 / 4.0, 0)))),
                            ("cls", json!("axis axis--count"))]));
    }
    items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT - 6.0)), ("y", json!(TOP - 14.0)), ("anchor", json!("end")),
                        ("text", json!("重量")), ("cls", json!("axis axis--head"))]));
    items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT + pw + 6.0)), ("y", json!(TOP - 14.0)), ("anchor", json!("start")),
                        ("text", json!("枚数")), ("cls", json!("axis axis--head axis--count"))]));

    let bw = step * 0.64;
    for i in 0..n {
        let x = LEFT + i as f64 * step + step * 0.18;
        if use_stacks {
            let mut acc = 0.0;
            for st in stacks {
                let v = st.vals.get(i).copied().unwrap_or(0.0);
                if v <= 0.0 {
                    continue;
                }
                let (ya, yb) = (base_y - ph * acc / wmax, base_y - ph * (acc + v) / wmax);
                items.push(obj(vec![("t", json!("rect")), ("x", json!(x)), ("y", json!(yb)), ("w", json!(bw)), ("h", json!(ya - yb)),
                                    ("cls", json!(format!("bar bar--seg mark-{}", st.mark)))]));
                acc += v;
            }
        } else {
            let v = p.weights.get(i).copied().unwrap_or(0.0);
            if v > 0.0 {
                let h = ph * v / wmax;
                items.push(obj(vec![("t", json!("rect")), ("x", json!(x)), ("y", json!(base_y - h)), ("w", json!(bw)), ("h", json!(h)),
                                    ("cls", json!(format!("bar mark-{}", p.mark)))]));
            }
        }
    }
    for i in 0..p.days_in_month {
        let sun = has_ym && weekday(y0, m0, i as i32 + 1) == Some(6);
        items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT + i as f64 * step + step / 2.0)), ("y", json!(p.height - 12.0)),
                            ("anchor", json!("middle")), ("text", json!(format!("{}", i + 1))),
                            ("cls", json!(if sun { "axis axis--day axis--sun" } else { "axis axis--day" }))]));
    }
    items.push(obj(vec![("t", json!("line")), ("x1", json!(LEFT)), ("y1", json!(base_y)), ("x2", json!(LEFT + pw)),
                        ("y2", json!(base_y)), ("cls", json!("base"))]));

    let pts: Vec<(f64, f64)> = (0..p.days_in_month.min(n))
        .map(|i| {
            let cv = p.counts.get(i).copied().unwrap_or(0) as f64;
            (r1(LEFT + i as f64 * step + step / 2.0), r1(base_y - ph * cv / cmax))
        })
        .collect();
    if !pts.is_empty() {
        let pj: Vec<J> = pts.iter().map(|(x, y)| json!([x, y])).collect();
        items.push(obj(vec![("t", json!("polyline")), ("points", J::Array(pj.clone())), ("cls", json!("line line--halo"))]));
        items.push(obj(vec![("t", json!("polyline")), ("points", J::Array(pj)), ("cls", json!("line mark-count"))]));
        for (x, y) in &pts {
            items.push(obj(vec![("t", json!("dot")), ("x", json!(x)), ("y", json!(y)), ("r", json!(2.6)), ("cls", json!("dot mark-count"))]));
        }
    }
    for i in 0..p.days_in_month {
        let wv = p.weights.get(i).copied().unwrap_or(0.0);
        let cv = p.counts.get(i).copied().unwrap_or(0);
        let lab = if has_ym { day_label(y0, m0, i as i32 + 1) } else { format!("{}日", i + 1) };
        let mut parts = vec![format!("{lab}  重量 {} kg・枚数 {} 枚", fixed_comma(wv, 1), int_comma(cv))];
        if use_stacks {
            parts.push(
                stacks.iter().map(|st| format!("{} {} kg", st.name, fixed_comma(st.vals.get(i).copied().unwrap_or(0.0), 1)))
                    .collect::<Vec<_>>().join("・"),
            );
        }
        items.push(obj(vec![("t", json!("rect")), ("x", json!(LEFT + i as f64 * step)), ("y", json!(TOP)), ("w", json!(step)),
                            ("h", json!(ph)), ("cls", json!("hit")), ("tip", json!(parts.join("\n")))]));
    }
    let mut legend: Vec<J> = stacks.iter().map(|st| json!({"label": st.name, "mark": st.mark, "shape": "bar"})).collect();
    if legend.is_empty() {
        legend.push(json!({"label": "重量", "mark": p.mark, "shape": "bar"}));
    }
    legend.push(json!({"label": "枚数", "mark": "count", "shape": "line"}));
    json!({
        "title": p.title, "note": p.note, "viewBox": [0.0, 0.0, W, p.height], "items": items, "legend": legend,
        "stacked": use_stacks, "weight_total": round6(p.weights.iter().fold(0.0, |a, b| a + b)),
        "count_total": p.counts.iter().sum::<i64>(),
    })
}

/// 月の集計のグラフ一式: 合計（直で積む）と直別 3 枚
#[allow(clippy::too_many_arguments)]
pub fn month_charts(title: &str, total_w: &[f64], total_c: &[i64], shift_w: &[Vec<f64>; 3], shift_c: &[Vec<i64>; 3],
                    days_in_month: usize, year: i32, month: i32, with_shift: bool, shift_note: &str) -> J {
    let stacks: Vec<Stack> = if with_shift {
        (1..=3).map(|k| Stack { name: format!("{k}直"), mark: shift_mark(k), vals: &shift_w[k - 1] }).collect()
    } else {
        Vec::new()
    };
    let total = bar_line(BarLine {
        title: title.into(), weights: total_w, counts: total_c, days_in_month, note: String::new(), height: 320.0,
        year, month, mark: "total", stacks, wmax: None, cmax: None,
    });
    let maxw = (0..3).map(|k| shift_w[k].iter().copied().fold(0.0, f64::max)).fold(0.0, f64::max);
    let wmax = nice_max(maxw, 4.0);
    let per: Vec<J> = (1..=3)
        .map(|k| bar_line(BarLine {
            title: format!("{k}直"), weights: &shift_w[k - 1], counts: &shift_c[k - 1], days_in_month, note: shift_note.into(),
            height: 170.0, year, month, mark: shift_mark(k), stacks: Vec::new(), wmax: Some(wmax), cmax: None,
        }))
        .collect();
    json!({"total": total, "shift": per})
}

const CAT_COLORS: usize = 9;
const OTHER: &str = "cat-10";

/// グループ → 色の印（年度の重量の多い 9 グループに番号順で 1〜9 色目、残りは「その他」）
pub fn group_marks(groups: &[J], months: &[J]) -> Vec<(i64, String)> {
    let mut totals: Vec<(i64, f64, i64)> = Vec::new();
    for (i, gr) in groups.iter().enumerate() {
        let no = gr["no"].as_i64().unwrap();
        let t = months.iter().map(|mo| mo["weight"][i].as_f64().unwrap_or(0.0)).fold(0.0, |a, b| a + b);
        let c: i64 = months.iter().map(|mo| mo["count"][i].as_i64().unwrap_or(0)).sum();
        totals.push((no, t, c));
    }
    let live: Vec<&(i64, f64, i64)> = totals.iter().filter(|x| x.1 > 0.0 || x.2 > 0).collect();
    let mut sorted = live.clone();
    sorted.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap().then(b.2.cmp(&a.2)).then(a.0.cmp(&b.0)));
    let mut top: Vec<i64> = sorted.iter().take(CAT_COLORS).map(|x| x.0).collect();
    top.sort();
    let mut out: Vec<(i64, String)> = Vec::new();
    for (k, no) in top.iter().enumerate() {
        out.push((*no, format!("cat-{}", k + 1)));
    }
    for x in live {
        if !out.iter().any(|(n, _)| *n == x.0) {
            out.push((x.0, OTHER.into()));
        }
    }
    out
}

fn year_chart(fy: i32, months: &[J], groups: &[J], measure: &str, marks: &HashMap<i64, String>, height: f64) -> J {
    let (pw, ph) = (W - LEFT - 20.0, height - TOP - BOTTOM);
    let n = if months.is_empty() { 12 } else { months.len() };
    let step = pw / n as f64;
    let base_y = TOP + ph;
    let unit = if measure == "weight" { "kg" } else { "枚" };
    let fmt = |v: f64| if measure == "weight" { fixed_comma(v, 1) } else { int_comma(v.trunc() as i64) };
    let no = |gr: &J| gr["no"].as_i64().unwrap();
    let order: Vec<&J> = groups.iter().filter(|gr| marks.get(&no(gr)).map(|m| m != OTHER).unwrap_or(false)).collect();
    let others: Vec<&J> = groups.iter().filter(|gr| marks.get(&no(gr)).map(|m| m == OTHER).unwrap_or(false)).collect();
    let idx: HashMap<i64, usize> = groups.iter().enumerate().map(|(i, gr)| (no(gr), i)).collect();
    let val = |mo: &J, gr: &J| mo[measure][idx[&no(gr)]].as_f64().unwrap_or(0.0);
    let segs = |mo: &J| -> Vec<(String, String, f64)> {
        let mut out: Vec<(String, String, f64)> =
            order.iter().map(|gr| (gr["name"].as_str().unwrap_or("").to_string(), marks[&no(gr)].clone(), val(mo, gr))).collect();
        if !others.is_empty() {
            out.push(("その他".into(), OTHER.into(), others.iter().map(|gr| val(mo, gr)).fold(0.0, |a, b| a + b)));
        }
        out
    };
    let tops: Vec<f64> = months.iter().map(|mo| segs(mo).iter().map(|s| s.2).fold(0.0, |a, b| a + b)).collect();
    let vmax = nice_max(if tops.is_empty() { 0.0 } else { tops.iter().copied().fold(f64::NEG_INFINITY, f64::max) }, 4.0);
    let mut items: Vec<J> = Vec::new();
    for k in 0..5 {
        let y = base_y - ph * k as f64 / 4.0;
        items.push(obj(vec![("t", json!("line")), ("x1", json!(LEFT)), ("y1", json!(y)), ("x2", json!(LEFT + pw)), ("y2", json!(y)), ("cls", json!("grid"))]));
        let txt = if measure == "weight" { fmt_kg(vmax * k as f64 / 4.0) } else { format!("{}枚", fixed_comma(vmax * k as f64 / 4.0, 0)) };
        items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT - 6.0)), ("y", json!(y + 4.0)), ("anchor", json!("end")), ("text", json!(txt)), ("cls", json!("axis"))]));
    }
    items.push(obj(vec![("t", json!("text")), ("x", json!(LEFT - 6.0)), ("y", json!(TOP - 14.0)), ("anchor", json!("end")),
                        ("text", json!(if measure == "weight" { "重量" } else { "枚数" })), ("cls", json!("axis axis--head"))]));
    let bw = step * 0.62;
    for (i, mo) in months.iter().enumerate() {
        let x = LEFT + i as f64 * step + (step - bw) / 2.0;
        let mut acc = 0.0;
        for (_, mk, v) in segs(mo) {
            if v <= 0.0 {
                continue;
            }
            let (ya, yb) = (base_y - ph * acc / vmax, base_y - ph * (acc + v) / vmax);
            items.push(obj(vec![("t", json!("rect")), ("x", json!(x)), ("y", json!(yb)), ("w", json!(bw)), ("h", json!(ya - yb)),
                                ("cls", json!(format!("bar bar--seg mark-{mk}")))]));
            acc += v;
        }
        if acc > 0.0 {
            let label = if measure == "weight" {
                if acc >= 1000.0 { format!("{}t", fixed_comma(acc / 1000.0, 1)) } else { format!("{}kg", fixed_comma(acc, 0)) }
            } else {
                int_comma(acc.trunc() as i64)
            };
            items.push(obj(vec![("t", json!("text")), ("x", json!(x + bw / 2.0)), ("y", json!(base_y - ph * acc / vmax - 5.0)),
                                ("anchor", json!("middle")), ("text", json!(label)), ("cls", json!("value"))]));
        }
        let month = mo["month"].as_i64().unwrap();
        items.push(obj(vec![("t", json!("text")), ("x", json!(x + bw / 2.0)), ("y", json!(height - 12.0)), ("anchor", json!("middle")),
                            ("text", json!(format!("{month}月"))), ("cls", json!("axis axis--month"))]));
        if month == 1 || i == 0 {
            items.push(obj(vec![("t", json!("text")), ("x", json!(x + bw / 2.0)), ("y", json!(height - 0.5)), ("anchor", json!("middle")),
                                ("text", json!(format!("{}年", mo["year"].as_i64().unwrap()))), ("cls", json!("axis axis--year"))]));
        }
    }
    items.push(obj(vec![("t", json!("line")), ("x1", json!(LEFT)), ("y1", json!(base_y)), ("x2", json!(LEFT + pw)), ("y2", json!(base_y)), ("cls", json!("base"))]));
    for (i, mo) in months.iter().enumerate() {
        let mut lines = vec![format!("{}年{}月  計 {} {unit}", mo["year"].as_i64().unwrap(), mo["month"].as_i64().unwrap(), fmt(tops[i]))];
        for (name, _, v) in segs(mo).into_iter().rev() {
            if v != 0.0 {
                lines.push(format!("  {name} {} {unit}", fmt(v)));
            }
        }
        items.push(obj(vec![("t", json!("rect")), ("x", json!(LEFT + i as f64 * step)), ("y", json!(TOP)), ("w", json!(step)), ("h", json!(ph)),
                            ("cls", json!("hit")), ("tip", json!(lines.join("\n"))), ("ym", json!([mo["year"], mo["month"]]))]));
    }
    let mut legend: Vec<J> = order.iter().map(|gr| json!({"label": gr["name"], "mark": marks[&no(gr)], "shape": "bar", "no": no(gr)})).collect();
    if !others.is_empty() {
        let names: Vec<&str> = others.iter().map(|gr| gr["name"].as_str().unwrap_or("")).collect();
        legend.push(json!({"label": format!("その他（{}）", names.join("・")), "mark": OTHER, "shape": "bar"}));
    }
    json!({"title": format!("{fy}年度 月別（グループ別）"), "viewBox": [0.0, 0.0, W, height], "items": items, "legend": legend,
           "measure": measure, "total": round6(tops.iter().fold(0.0, |a, b| a + b))})
}

pub fn year_charts(fy: i32, months: &[J], groups: &[J]) -> J {
    let marks_v = group_marks(groups, months);
    let marks: HashMap<i64, String> = marks_v.iter().cloned().collect();
    let mut mj = Map::new();
    for (k, v) in &marks_v {
        mj.insert(k.to_string(), json!(v));
    }
    json!({"marks": J::Object(mj),
           "weight": year_chart(fy, months, groups, "weight", &marks, 300.0),
           "count": year_chart(fy, months, groups, "count", &marks, 300.0)})
}

/// その月の日数（"pw" の割り付けに使う）
pub fn days_in_month(y: i32, m: i32) -> usize {
    let (ny, nm) = if m == 12 { (y + 1, 1) } else { (y, m + 1) };
    let first = NaiveDate::from_ymd_opt(y, m as u32, 1).unwrap();
    let next = NaiveDate::from_ymd_opt(ny, nm as u32, 1).unwrap();
    (next - first).num_days() as usize
}
