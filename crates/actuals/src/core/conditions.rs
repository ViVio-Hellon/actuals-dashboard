//! グループの条件表（旧 設定シート 5〜19 行 ＋ 足した列）。Python 版 conditions.py の移植。
//!
//! 1 行が 1 グループ。値は 3 種類: 空（旧シートの列では VBA と同じく 0 / "" として比べる）・"*"（条件なし）・数または文字。
//! 足した列（製造材質・単重の下限・上限の「未満」）は空を「条件なし」として持つ。
use serde_json::{json, Map, Value as J};

use super::columns::BASES;
use super::value::Value;

pub const GROUP_COUNT: usize = 15;

/// (key, 旧シートの列, 見出し, 種類 name / flag / mat / num)
pub const FIELDS: [(&str, &str, &str, &str); 33] = [
    ("name", "C", "グループ名", "name"),
    ("vc", "D", "VC有無", "flag"),
    ("mat", "E", "材質", "mat"),
    ("t_min", "F", "板厚 MIN≦", "num"),
    ("t_max", "G", "板厚 ≦MAX", "num"),
    ("w_min", "H", "板幅 MIN≦", "num"),
    ("w_max", "I", "板幅 ≦MAX", "num"),
    ("l_min", "J", "板丈 MIN≦", "num"),
    ("l_gt", "K", "板丈 MIN＜", "num"),
    ("l_max", "L", "板丈 ≦MAX", "num"),
    ("wt_max", "M", "単重 ≦MAX", "num"),
    ("not_use", "N", "NOT 使用", "flag"),
    ("not_mat", "O", "NOT 材質", "mat"),
    ("not_t_min", "P", "NOT 板厚 MIN≦", "num"),
    ("not_t_max", "Q", "NOT 板厚 ≦MAX", "num"),
    ("not_w_min", "R", "NOT 板幅 MIN≦", "num"),
    ("not_w_max", "S", "NOT 板幅 ≦MAX", "num"),
    ("not_l_min", "T", "NOT 板丈 MIN≦", "num"),
    ("not_l_gt", "U", "NOT 板丈 MIN＜", "num"),
    ("not_l_max", "V", "NOT 板丈 ≦MAX", "num"),
    ("not_wt_max", "W", "NOT 単重 ≦MAX", "num"),
    ("mmat", "", "製造材質", "mat"),
    ("wt_min", "", "単重 MIN≦", "num"),
    ("t_lt", "", "板厚 ＜MAX", "num"),
    ("w_lt", "", "板幅 ＜MAX", "num"),
    ("l_lt", "", "板丈 ＜MAX", "num"),
    ("wt_lt", "", "単重 ＜MAX", "num"),
    ("not_mmat", "", "NOT 製造材質", "mat"),
    ("not_wt_min", "", "NOT 単重 MIN≦", "num"),
    ("not_t_lt", "", "NOT 板厚 ＜MAX", "num"),
    ("not_w_lt", "", "NOT 板幅 ＜MAX", "num"),
    ("not_l_lt", "", "NOT 板丈 ＜MAX", "num"),
    ("not_wt_lt", "", "NOT 単重 ＜MAX", "num"),
];
pub const LEGACY_COUNT: usize = 21;

pub fn field_index(key: &str) -> Option<usize> {
    FIELDS.iter().position(|f| f.0 == key)
}

pub fn field_keys() -> impl Iterator<Item = &'static str> {
    FIELDS.iter().map(|f| f.0)
}

pub fn is_new_key(key: &str) -> bool {
    field_index(key).map(|i| i >= LEGACY_COUNT).unwrap_or(false)
}

pub const RULE_NOT_MATERIAL: [(&str, &str); 2] =
    [("material", "材質と比べる（修正版）"), ("temper_val", "調質の数値と比べる（VBA と同じ）")];
pub const RULE_NOT_HIT: [(&str, &str); 2] =
    [("skip", "その行だけ外して次の行へ（修正版）"), ("stop", "判定をやめる（VBA と同じ）")];

pub fn rule_label(table: &[(&str, &str)], key: &str) -> String {
    table.iter().find(|x| x.0 == key).map(|x| x.1.to_string()).unwrap_or_default()
}

/// 1 行（FIELDS の順に値を持つ）
#[derive(Clone, Debug, PartialEq)]
pub struct CondRow(pub Vec<Value>);

impl CondRow {
    pub fn get(&self, key: &str) -> &Value {
        static EMPTY: Value = Value::Empty;
        field_index(key).map(|i| &self.0[i]).unwrap_or(&EMPTY)
    }

    pub fn set(&mut self, key: &str, v: Value) {
        if let Some(i) = field_index(key) {
            self.0[i] = v;
        }
    }

    pub fn name(&self) -> String {
        match self.get("name") {
            Value::Empty => String::new(),
            v => v.py_str(),
        }
    }

    pub fn to_json(&self) -> J {
        let mut m = Map::new();
        for (i, f) in FIELDS.iter().enumerate() {
            m.insert(f.0.to_string(), self.0[i].to_json());
        }
        J::Object(m)
    }
}

pub fn empty_row() -> CondRow {
    CondRow(
        FIELDS
            .iter()
            .enumerate()
            .map(|(i, _)| if i >= LEGACY_COUNT { Value::text("*") } else { Value::Empty })
            .collect(),
    )
}

/// 保存の形（JSON の 1 行）を読む。足した列の空は「条件なし」
pub fn normalize_row(r: &J) -> CondRow {
    let mut out = empty_row();
    for (i, f) in FIELDS.iter().enumerate() {
        let v = r.get(f.0).map(Value::from_json).unwrap_or(Value::Empty);
        let v = if i >= LEGACY_COUNT && (v.is_empty() || matches!(&v, Value::Text(s) if s.is_empty())) {
            Value::text("*")
        } else {
            v
        };
        out.0[i] = v;
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct ConditionSet {
    pub rows: Vec<CondRow>,
    pub basis_main: String,
    pub basis_not: String,
    pub rule_not_material: String,
    pub rule_not_hit: String,
    /// 見る順番（グループの番号の並び）。番号とは別に持つ。既定は 1〜15
    pub order: Vec<usize>,
    pub rev: i64,
    pub updated_at: String,
    pub updated_by: String,
}

fn read_order(v: Option<&J>) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::new();
    if let Some(J::Array(a)) = v {
        for x in a {
            let n = match x {
                J::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
                J::String(s) => s.trim().parse::<i64>().ok(),
                J::Bool(b) => Some(*b as i64),
                _ => None,
            };
            if let Some(n) = n {
                if (1..=GROUP_COUNT as i64).contains(&n) && !out.contains(&(n as usize)) {
                    out.push(n as usize);
                }
            }
        }
    }
    for n in 1..=GROUP_COUNT {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn s_or(v: Option<&J>, d: &str) -> String {
    match v {
        Some(J::String(s)) if !s.is_empty() => s.clone(),
        _ => d.to_string(),
    }
}

impl ConditionSet {
    /// Python 版の ConditionSet(rows=…) と同じ既定値
    pub fn new(rows: Vec<CondRow>) -> ConditionSet {
        ConditionSet {
            rows,
            basis_main: "ｵｰﾀﾞｰ".into(),
            basis_not: "ｵｰﾀﾞｰ".into(),
            rule_not_material: RULE_NOT_MATERIAL[0].0.into(),
            rule_not_hit: RULE_NOT_HIT[0].0.into(),
            order: (1..=GROUP_COUNT).collect(),
            rev: 0,
            updated_at: String::new(),
            updated_by: String::new(),
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.rows.iter().map(|r| r.name()).collect()
    }

    pub fn from_json(d: &J) -> ConditionSet {
        let mut rows: Vec<CondRow> = d
            .get("rows")
            .and_then(|r| r.as_array())
            .map(|a| a.iter().take(GROUP_COUNT).map(normalize_row).collect())
            .unwrap_or_default();
        while rows.len() < GROUP_COUNT {
            rows.push(empty_row());
        }
        ConditionSet {
            rows,
            basis_main: s_or(d.get("basis_main"), "ｵｰﾀﾞｰ"),
            basis_not: s_or(d.get("basis_not"), "ｵｰﾀﾞｰ"),
            rule_not_material: s_or(d.get("rule_not_material"), "material"),
            rule_not_hit: s_or(d.get("rule_not_hit"), "skip"),
            order: read_order(d.get("order")),
            rev: d.get("rev").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))).unwrap_or(0),
            updated_at: s_or(d.get("updated_at"), ""),
            updated_by: s_or(d.get("updated_by"), ""),
        }
    }

    pub fn to_json(&self) -> J {
        json!({
            "rows": self.rows.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
            "basis_main": self.basis_main, "basis_not": self.basis_not,
            "rule_not_material": self.rule_not_material, "rule_not_hit": self.rule_not_hit,
            "order": self.order, "rev": self.rev, "updated_at": self.updated_at, "updated_by": self.updated_by,
        })
    }

    /// 旧 VBA と同じ判定方式にした写し（照合・並行運用の確認用）
    pub fn vba_compatible(&self) -> ConditionSet {
        let mut c = self.clone();
        c.rule_not_material = "temper_val".into();
        c.rule_not_hit = "stop".into();
        c
    }

    fn with_rows(rows: Vec<CondRow>) -> ConditionSet {
        ConditionSet {
            rows,
            basis_main: "ｵｰﾀﾞｰ".into(),
            basis_not: "ｵｰﾀﾞｰ".into(),
            rule_not_material: "material".into(),
            rule_not_hit: "skip".into(),
            order: (1..=GROUP_COUNT).collect(),
            rev: 0,
            updated_at: String::new(),
            updated_by: String::new(),
        }
    }
}

fn is_num_char(c: char) -> bool {
    c.is_ascii_digit()
}

/// 画面から来た文字を、旧シートに打った時と同じ型にする（数に見えれば数）
pub fn parse_cell(kind: &str, text: &J) -> Value {
    let s = match text {
        J::Null => return Value::Empty,
        J::String(s) => s,
        other => return Value::from_json(other),
    };
    let t: String = s
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(c as u32 - '０' as u32 + '0' as u32).unwrap(),
            '．' => '.',
            '＊' => '*',
            '－' => '-',
            c => c,
        })
        .collect();
    if t.is_empty() {
        return Value::Empty;
    }
    if t == "*" {
        return Value::text("*");
    }
    if is_plain_number(&t) {
        let f: f64 = t.trim_start_matches('+').parse().unwrap_or(0.0);
        if f.fract() == 0.0 && !t.contains('.') {
            return Value::Int(f as i64);
        }
        return Value::Float(f);
    }
    if kind == "mat" || kind == "name" {
        Value::Text(s.trim().to_string())
    } else {
        Value::Text(t)
    }
}

/// [+-]?(\d+\.?\d*|\.\d+) に全部当てはまるか
fn is_plain_number(t: &str) -> bool {
    let b = t.strip_prefix(['+', '-']).unwrap_or(t);
    if b.is_empty() {
        return false;
    }
    let (int, frac) = match b.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (b, None),
    };
    if !int.chars().all(is_num_char) || frac.map(|f| !f.chars().all(is_num_char)).unwrap_or(false) {
        return false;
    }
    !int.is_empty() || frac.map(|f| !f.is_empty()).unwrap_or(false)
}

/// 入力の誤りを文章で返す。空なら保存してよい
pub fn validate(cs: &ConditionSet) -> Vec<String> {
    let mut p = Vec::new();
    if !BASES.contains(&cs.basis_main.as_str()) || !BASES.contains(&cs.basis_not.as_str()) {
        p.push("寸法の基準は「製造」か「ｵｰﾀﾞｰ」を選んでください。".to_string());
    }
    if !RULE_NOT_MATERIAL.iter().any(|x| x.0 == cs.rule_not_material) || !RULE_NOT_HIT.iter().any(|x| x.0 == cs.rule_not_hit) {
        p.push("判定方式の指定が不正です。".to_string());
    }
    if cs.rows.len() != GROUP_COUNT {
        p.push(format!("条件は {GROUP_COUNT} 行です。"));
    }
    for (i, r) in cs.rows.iter().enumerate() {
        let i = i + 1;
        for (k, f) in FIELDS.iter().enumerate() {
            let v = &r.0[k];
            if v.is_empty() {
                continue;
            }
            match f.3 {
                "flag" if !v.is_star() => p.push(format!("{i} 行目「{}」は * か空欄にしてください（いま: {}）。", f.2, v.py_str())),
                "num" if !(v.is_star() || v.is_number()) => {
                    p.push(format!("{i} 行目「{}」は数か * にしてください（いま: {}）。", f.2, v.py_str()))
                }
                "name" if !matches!(v, Value::Text(_) | Value::Int(_) | Value::Float(_)) => {
                    p.push(format!("{i} 行目「{}」が不正です。", f.2))
                }
                _ => {}
            }
        }
    }
    p
}

/// 空欄が 0 として比べられる箇所（旧 VBA と同じ動き）を知らせる
pub fn blank_warnings(cs: &ConditionSet) -> Vec<String> {
    let mut out = Vec::new();
    for (i, r) in cs.rows.iter().enumerate() {
        let mat = r.get("mat");
        if mat.is_empty() || matches!(mat, Value::Text(s) if s.is_empty()) {
            continue;
        }
        let blanks: Vec<&str> = FIELDS[3..11].iter().filter(|f| r.get(f.0).is_empty()).map(|f| f.2).collect();
        if !blanks.is_empty() {
            out.push(format!("{} 行目 {}: {} が空欄です（0 として比べます）。", i + 1, r.name(), blanks.join(", ")));
        }
    }
    out
}

fn v(j: J) -> Value {
    Value::from_json(&j)
}

/// 受領ブック（設定シート 5〜19 行、E3 / O3 = ｵｰﾀﾞｰ）の値（旧ツールの条件。試験・照合用）
pub fn vba_sheet_conditions() -> ConditionSet {
    let s = "*";
    let sheet: Vec<Vec<J>> = vec![
        vec![json!("丸徳ﾗｲﾝ"), J::Null, json!(s), json!(0.1), json!(7), json!(150), json!(1250), json!(0), json!(s), json!(2502.5), json!(s), json!(s), json!(s), json!(3), json!(4), json!(1250), json!(1250), json!(2500), json!(s), json!(2500), json!(s)],
        vec![json!("自転車部品"), J::Null, json!("75S"), json!(6), json!(7.8), json!(150), json!(175), json!(800), json!(s), json!(850), json!(s)],
        vec![json!("陰極板"), J::Null, json!(s), json!(6), json!(6.5), json!(1200), json!(1325), json!(660), json!(s), json!(700), json!(s)],
        vec![json!("ﾊﾞﾗﾝｻｰﾗｲﾝ(532H)"), J::Null, json!("532H"), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s)],
        vec![json!("3SR指定"), J::Null, json!("3SR"), json!(s), json!(s), json!(850), json!(s), json!(2500), json!(s), json!(s), json!(s)],
        vec![json!("ﾄｯﾄ"), J::Null, json!(s), json!(0.8), json!(6), json!(650), json!(1601), json!(2400), json!(s), json!(4002), json!(80)],
        vec![json!("ﾄｯﾄ(3SR)"), J::Null, json!("3SR"), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s)],
        vec![json!("ﾊﾞﾗﾝｻｰﾗｲﾝ"), J::Null, json!(s), json!(0.8), json!(6), json!(400), json!(1601), json!(935), json!(s), json!(6002), json!(s)],
        vec![json!("L-1"), J::Null, json!(s), json!(4), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(1070), json!(s), json!(s), json!(s), json!(s), json!(0), json!(0), json!(73), json!(s)],
        vec![json!("生地その他"), J::Null, json!(s), json!(s), json!(6), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s)],
        vec![json!("SVC"), json!(s), json!(s), json!(0.6), json!(15), json!(400), json!(1250), json!(830), json!(s), json!(4002), json!(30)],
        vec![json!("LVC"), json!(s), json!(s), json!(1), json!(20), json!(730), json!(1600), json!(1500), json!(s), json!(5002), json!(s)],
        vec![json!("HVC"), json!(s), json!(s), json!(20), json!(s), json!(800), json!(s), json!(1300), json!(s), json!(s), json!(s)],
        vec![json!("VCその他"), json!(s), json!(s), json!(6), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(s), json!(1000), json!(1550), json!(2000), json!(s), json!(3055), json!(s)],
        vec![],
    ];
    let rows = sheet
        .into_iter()
        .map(|vals| {
            let mut r = empty_row();
            for (i, x) in vals.into_iter().enumerate() {
                r.0[i] = v(x);
            }
            r
        })
        .collect();
    ConditionSet::with_rows(rows)
}

pub const LVC_THIN_MATERIALS: &str = "-99*,3N*,4N*,5N*,F9*,A2ST,A995,E995,G995,NK01,U2ST,1070,2ST,9985";

/// 設備仕様（梱包のデータベースの「設備仕様」表）。寸法はオーダー、材質は製造材質。両端を含む
pub fn equipment_spec() -> Vec<(usize, J)> {
    vec![
        (6, json!({"name": "ﾄｯﾄ", "vc": null, "mat": "*", "t_min": 0.1, "t_max": 5, "w_min": 840, "w_max": 1650,
                   "l_min": 2440, "l_gt": "*", "l_max": 4100, "wt_min": 0, "wt_max": 80, "not_use": null})),
        (11, json!({"name": "SVC", "vc": "*", "mat": "*", "t_min": 0.6, "t_max": 4, "w_min": 400, "w_max": 1250,
                    "l_min": 830, "l_gt": "*", "l_max": 2500, "wt_min": 0, "wt_max": 30, "not_use": null})),
        (12, json!({"name": "LVC", "vc": "*", "mat": "*", "t_min": 1, "t_max": 20, "w_min": 730, "w_max": 1740,
                    "l_min": 1500, "l_gt": "*", "l_max": 5000, "wt_min": 0, "wt_max": 265,
                    "not_use": "*", "not_mat": "*", "not_mmat": LVC_THIN_MATERIALS, "not_t_min": "*", "not_t_max": "*",
                    "not_t_lt": 1.5, "not_w_min": "*", "not_w_max": "*", "not_l_min": "*", "not_l_gt": "*", "not_l_max": "*",
                    "not_wt_max": "*"})),
        (13, json!({"name": "HVC", "vc": "*", "mat": "*", "t_min": 8, "t_max": 200, "w_min": 800, "w_max": 1900,
                    "l_min": 1300, "l_gt": "*", "l_max": 3500, "wt_min": 0, "wt_max": 2000, "not_use": null})),
    ]
}

/// 設備仕様の行（空の行に spec を重ねたもの）
pub fn equipment_row(spec: &J) -> CondRow {
    let mut row = empty_row();
    if let Some(m) = spec.as_object() {
        for (k, x) in m {
            row.set(k, Value::from_json(x));
        }
    }
    row
}

/// 初期値: 受領ブックの設定シート ＋ 設備仕様（ﾄｯﾄ・SVC・LVC・HVC は設備仕様の条件に入れ替え）
pub fn default_conditions() -> ConditionSet {
    let mut cs = vba_sheet_conditions();
    for (no, spec) in equipment_spec() {
        cs.rows[no - 1] = equipment_row(&spec);
    }
    cs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_cells() {
        let d = json!({"rows": [], "order": ["x", 99, 2, 2]});
        assert_eq!(&ConditionSet::from_json(&d).order[..3], &[2, 1, 3]);
        assert_eq!(parse_cell("num", &json!("１２．５")), Value::Float(12.5));
        assert_eq!(parse_cell("num", &json!("12")), Value::Int(12));
        assert_eq!(parse_cell("num", &json!("12.0")), Value::Float(12.0));
        assert_eq!(parse_cell("num", &json!(" * ")), Value::text("*"));
        assert_eq!(parse_cell("mat", &json!(" 3SR ")), Value::text("3SR"));
        assert_eq!(parse_cell("num", &json!("")), Value::Empty);
        assert!(validate(&default_conditions()).is_empty());
    }
}
