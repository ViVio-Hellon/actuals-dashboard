//! ロットごとの計算とグループ判定（旧【02】グループ分け。Python 版 engine.py の移植）。
//!
//! 旧 VBA の手順をそのまま追う。変えたのは次の 2 点だけで、どちらも条件表の「判定方式」で旧 VBA と同じ動きに戻せる:
//! 1. NOT 条件の材質を「材質」と比べる（旧 VBA は Val(調質) と比べていた。列ずれ）
//! 2. NOT 条件に当たったら「その行だけ外して次の行へ」（旧 VBA は判定をやめ、未分類になっていた）
use chrono::{NaiveDateTime, Timelike};
use indexmap::IndexMap;
use serde_json::{json, Map, Value as J};

use super::columns as C;
use super::conditions::{CondRow, ConditionSet};
use super::pyfmt;
use super::value::Value;
use super::vba::{excel_value, like_contains, parse_datetime, v_eq, v_ge, v_le, v_lt, vba_round, vba_val};

pub const GENBA: &str = "genba";
pub const TAIYO: &str = "taiyo";

pub fn calendar_label(cal: &str) -> &'static str {
    if cal == GENBA { "現場暦" } else if cal == TAIYO { "太陽暦" } else { "" }
}

pub type Ymd = (Option<i32>, Option<i32>, Option<i32>);
pub type Raw = IndexMap<String, Value>;

#[derive(Clone, Debug)]
pub struct Lot {
    pub lot: String,
    pub raw: Raw,
    /// Excel に貼った時と同じ型にした値（判定用）
    pub v: Raw,
    pub unit_w: f64,
    pub count: Option<i64>,
    pub weight: Option<f64>,
    pub is_plate: bool,
    pub shape10: bool,
    pub genba: Ymd,
    pub taiyo: Ymd,
    pub choku: i32,
    pub box_end: Option<NaiveDateTime>,
}

static EMPTY: Value = Value::Empty;

impl Lot {
    pub fn get(&self, col: &str) -> &Value {
        self.v.get(col).unwrap_or(&EMPTY)
    }

    pub fn ymd(&self, cal: &str) -> Ymd {
        if cal == GENBA { self.genba } else { self.taiyo }
    }

    /// 直（現場暦のときだけ。太陽暦では直を計算しない）
    pub fn shift(&self, cal: &str) -> Option<i32> {
        if cal == GENBA { Some(self.choku) } else { None }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Judge {
    pub group: Option<usize>,
    pub simul: Option<String>,
    pub trace: Option<Vec<J>>,
}

/// 旧 VBA の Mid(値, 1, 4) / Mid(6, 2) / Mid(9, 2)。日時なら年月日
fn ymd_from(v: &Value) -> Ymd {
    if let Some(dt) = parse_datetime(v) {
        return (Some(dt.year()), Some(dt.month() as i32), Some(dt.day() as i32));
    }
    if v.is_empty() {
        return (None, None, None);
    }
    let s: Vec<char> = v.py_str().chars().collect();
    let part = |a: usize, n: usize| -> Option<i32> {
        if a >= s.len() {
            return None;
        }
        let t: String = s[a..(a + n).min(s.len())].iter().collect();
        if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) { t.parse().ok() } else { None }
    };
    (part(0, 4), part(5, 2), part(8, 2))
}

use chrono::Datelike;

pub fn compute_lot(raw: &Raw) -> Lot {
    let v: Raw = raw.iter().map(|(k, x)| (k.clone(), excel_value(x))).collect();
    let g = |c: &str| v.get(c).unwrap_or(&EMPTY);
    let unit_w = vba_round(vba_val(g(C::M_T)) * vba_val(g(C::M_W)) * vba_val(g(C::M_L)) * vba_val(g(C::SG)) / 1e6, 2);
    let count = if unit_w != 0.0 { Some(vba_round(vba_val(g(C::WEIGHT)) / unit_w, 0) as i64) } else { None };
    let w = g(C::WEIGHT);
    let box_date = g(C::BOX_DATE);
    let hour = parse_datetime(box_date).map(|d| d.hour()).unwrap_or(0);
    let choku = if (7..15).contains(&hour) { 1 } else if (15..23).contains(&hour) { 2 } else { 3 };
    let shape = g(C::SHAPE);
    let lot = match raw.get(C::LOT) {
        None | Some(Value::Empty) => String::new(),
        Some(x) => x.py_str(),
    };
    Lot {
        lot,
        raw: raw.clone(),
        unit_w,
        count,
        weight: w.as_f64(),
        is_plate: !v_eq(shape, &Value::Int(30)) || vba_val(g(C::M_L)) > 0.0,
        shape10: vba_val(shape) == 10.0,
        genba: ymd_from(box_date),
        taiyo: ymd_from(g(C::KURA_DATE)),
        choku,
        box_end: match g(C::BOX_END) {
            Value::Date(d) => Some(*d),
            _ => None,
        },
        v: v.clone(),
    }
}

/// 材質の条件。旧シートと同じ 1 つの値に加え、カンマ区切りの並びと末尾 * の前方一致を受ける
pub fn mat_match(cond: &Value, value: &Value) -> bool {
    if cond.is_star() {
        return true;
    }
    if let Value::Text(c) = cond {
        if c.contains(',') || c.contains('、') || (c.ends_with('*') && c.chars().count() > 1) {
            let text = match value {
                Value::Empty => String::new(),
                Value::Float(f) => pyfmt::g(*f),
                other => other.py_str(),
            };
            let text = text.trim().to_string();
            for part in c.replace('、', ",").split(',') {
                let p = part.trim();
                if p.is_empty() {
                    continue;
                }
                if let Some(prefix) = p.strip_suffix('*') {
                    if text.starts_with(prefix) {
                        return true;
                    }
                } else if v_eq(&Value::text(p), &Value::Text(text.clone())) {
                    return true;
                }
            }
            return false;
        }
    }
    v_eq(cond, value)
}

fn new_field(row: &CondRow, key: &str) -> Value {
    match row.get(key) {
        Value::Empty => Value::text("*"),
        Value::Text(s) if s.is_empty() => Value::text("*"),
        v => v.clone(),
    }
}

/// 1 行ぶんの条件（材質・板厚・板幅・板丈・単重）を個別に評価する（旧 VBA の入れ子の If と同じ比較）
fn checks(row: &CondRow, prefix: &str, lot: &Lot, cols: &C::Basis, mat_value: &Value, mat_by_val: bool) -> Vec<(&'static str, bool)> {
    let gk = |k: &str| row.get(&format!("{prefix}{k}")).clone();
    let n = |k: &str| new_field(row, &format!("{prefix}{k}"));
    let t = Value::Float(vba_val(lot.get(cols.t)));
    let w = Value::Float(vba_val(lot.get(cols.w)));
    let ln = Value::Float(vba_val(lot.get(cols.l)));
    let uw = Value::Float(lot.unit_w);
    let lt = |k: &str, x: &Value| {
        let c = n(k);
        c.is_star() || v_lt(x, &c)
    };
    let le_min = |k: &str, x: &Value| {
        let c = gk(k);
        c.is_star() || v_le(&c, x)
    };
    let ge_max = |k: &str, x: &Value| {
        let c = gk(k);
        c.is_star() || v_ge(&c, x)
    };
    let mat = gk("mat");
    let mat_ok = if mat_by_val {
        mat.is_star() || v_eq(&mat, &Value::Float(vba_val(mat_value)))
    } else {
        mat_match(&mat, mat_value)
    };
    let l_gt = gk("l_gt");
    let wt_min = n("wt_min");
    let mut out = vec![
        ("材質", mat_ok),
        ("板厚", le_min("t_min", &t) && ge_max("t_max", &t) && lt("t_lt", &t)),
        ("板幅", le_min("w_min", &w) && ge_max("w_max", &w) && lt("w_lt", &w)),
        ("板丈", le_min("l_min", &ln) && (l_gt.is_star() || v_lt(&l_gt, &ln)) && ge_max("l_max", &ln) && lt("l_lt", &ln)),
        ("単重", ge_max("wt_max", &uw) && (wt_min.is_star() || v_le(&wt_min, &uw)) && lt("wt_lt", &uw)),
    ];
    let mmat = n("mmat");
    if !mmat.is_star() {
        out.insert(1, ("製造材質", mat_match(&mmat, lot.get(C::M_MAT))));
    }
    out
}

fn checks_json(c: &[(&str, bool)]) -> J {
    J::Array(c.iter().map(|(f, ok)| json!({"field": f, "ok": ok})).collect())
}

pub fn classify(lot: &Lot, cs: &ConditionSet, want_trace: bool) -> Judge {
    let main_cols = C::basis(if cs.basis_main == "ｵｰﾀﾞｰ" { "ｵｰﾀﾞｰ" } else { "製造" });
    let not_cols = C::basis(if cs.basis_not == "ｵｰﾀﾞｰ" { "ｵｰﾀﾞｰ" } else { "製造" });
    let legacy_mat = cs.rule_not_material == "temper_val";
    let stop_on_not = cs.rule_not_hit == "stop";
    let not_mat_value = if legacy_mat { lot.get(not_cols.tmp).clone() } else { lot.get(not_cols.mat).clone() };

    let mut group: Option<usize> = None;
    let mut first = true;
    let mut flag_v = false;
    let mut simul: Option<String> = None;
    let mut trace: Option<Vec<J>> = if want_trace { Some(Vec::new()) } else { None };
    let vc = lot.get(C::VC);
    let vc_on = vba_val(vc) == 1.0 || v_eq(vc, &Value::text("01"));
    let star = Value::text("*");

    for (rank0, &idx) in cs.order.iter().enumerate() {
        let rank = rank0 + 1;
        let row = &cs.rows[idx - 1];
        let mut step = Map::new();
        step.insert("row".into(), json!(idx));
        step.insert("rank".into(), json!(rank));
        step.insert("name".into(), json!(row.name()));
        if *row.get("not_use") == star {
            let nc = checks(row, "not_", lot, &not_cols, &not_mat_value, legacy_mat);
            let hit = nc.iter().all(|(_, ok)| *ok);
            step.insert("not".into(), checks_json(&nc));
            step.insert("not_hit".into(), json!(hit));
            if hit {
                if stop_on_not {
                    step.insert("result".into(), json!("NOT 条件に当たったため判定を終了"));
                    if let Some(t) = trace.as_mut() {
                        t.push(J::Object(step));
                    }
                    break;
                }
                step.insert("result".into(), json!("NOT 条件に当たったためこの行を外す"));
                if let Some(t) = trace.as_mut() {
                    t.push(J::Object(step));
                }
                continue;
            }
        }
        if lot.is_plate {
            let mc = checks(row, "", lot, &main_cols, lot.get(main_cols.mat), false);
            step.insert("main".into(), checks_json(&mc));
            if mc.iter().all(|(_, ok)| *ok) {
                if first {
                    group = Some(idx);
                    first = false;
                    step.insert("result".into(), json!("最初に当たった行"));
                } else {
                    step.insert("result".into(), json!("当たり（先の行で決定済み）"));
                }
                let course = lot.get(C::COURSE);
                let (face, back) = (lot.get(C::FACE_VC), lot.get(C::BACK_VC));
                let empty = Value::text("");
                if like_contains(course, "LS4 VC") {
                    if v_eq(face, &Value::text("B535")) && v_eq(back, &empty) {
                        flag_v = true;
                        simul = Some("L".into());
                    }
                } else if like_contains(course, "FS4 VC")
                    && (v_eq(face, &Value::text("SPV2001")) || v_eq(face, &Value::text("AL-200")))
                    && v_eq(back, &empty)
                {
                    flag_v = true;
                    simul = Some("F".into());
                }
                if !flag_v && *row.get("vc") == star && vc_on {
                    group = Some(idx);
                    step.insert("result".into(), json!("VC 行に当たったため確定"));
                    if let Some(t) = trace.as_mut() {
                        t.push(J::Object(step));
                    }
                    break;
                }
            } else {
                step.insert("result".into(), json!("外れ"));
            }
        } else {
            step.insert("result".into(), json!("板ではないため対象外"));
        }
        if let Some(t) = trace.as_mut() {
            t.push(J::Object(step));
        }
    }
    Judge { group, simul, trace }
}
