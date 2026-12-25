//! VBA / Excel と同じ結果を出すための小さな部品（Python 版 vba_compat.py の移植。結果は 1 件もずれない）。
//!
//! - vba_val      … VBA の Val()。文字の先頭から数として読める所までを数にする
//! - vba_round    … VBA の Format(x, "0.00") の丸め（四捨五入。2 進の誤差は 15 桁で丸めてから）
//! - variant_cmp  … VBA の Variant どうしの比較（空は 0 か ""、数値と文字では数値が小さい）
//! - excel_value  … Excel のセルへ文字を貼った時の型変換（"5083" → 5083、日時の文字 → 日時）
use std::cmp::Ordering;
use std::str::FromStr;

use chrono::{NaiveDate, NaiveDateTime};
use once_cell::sync::Lazy;
use regex::Regex;
use rust_decimal::{Decimal, RoundingStrategy};

use super::pyfmt;
use super::value::Value;

static VAL_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eEdD][+-]?\d+)?").unwrap());
static VAL_NOEXP_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[+-]?(?:\d+\.?\d*|\.\d+)").unwrap());
static NUM_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?$").unwrap());
static COMMA_NUM_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[+-]?\d{1,3}(?:,\d{3})+(?:\.\d+)?$").unwrap());
static DT_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(\d{4})[-/](\d{1,2})[-/](\d{1,2})(?:[ T](\d{1,2}):(\d{1,2})(?::(\d{1,2})(?:\.\d+)?)?)?$").unwrap()
});

/// Python の float()（"1e5"・".5"・"5." を読む）
fn py_float(s: &str) -> Option<f64> {
    let t = s.trim();
    let t = t.strip_prefix('+').unwrap_or(t);
    f64::from_str(t).ok()
}

/// VBA の Val()。空は 0。日付は文字（yyyy/mm/dd …）にしてから読むので年になる。
pub fn vba_val(v: &Value) -> f64 {
    let s = match v {
        Value::Empty => return 0.0,
        Value::Bool(b) => return if *b { -1.0 } else { 0.0 },
        Value::Int(i) => return *i as f64,
        Value::Float(f) => return *f,
        Value::Date(d) => d.format("%Y/%m/%d %H:%M:%S").to_string(),
        Value::Text(s) => s.clone(),
    };
    // Val は空白・タブ・改行を読み飛ばす（"1 2" は 12）
    let s: String = s.chars().filter(|c| !matches!(c, ' ' | '\t' | '\r' | '\n')).collect();
    let Some(m) = VAL_RE.find(&s) else { return 0.0 };
    let text = m.as_str().replace(['d', 'D'], "e");
    match py_float(&text) {
        Some(f) => f,
        None => VAL_NOEXP_RE.find(&text).and_then(|m| py_float(m.as_str())).unwrap_or(0.0),
    }
}

fn dec15(x: f64) -> Decimal {
    let s = pyfmt::g_prec(x, 15);
    Decimal::from_str(&s).or_else(|_| Decimal::from_scientific(&s)).unwrap_or_default()
}

/// Format(x, "0.00") と同じ丸め。1.005 は 1.01 になる。
pub fn vba_round(x: f64, digits: u32) -> f64 {
    let q = dec15(x).round_dp_with_strategy(digits, RoundingStrategy::MidpointAwayFromZero);
    f64::from_str(&q.to_string()).unwrap_or(0.0)
}

/// 表示用。Format(x, "0.000") のように、数でない値はそのまま文字にする。
pub fn format_fixed(x: &Value, digits: u32) -> String {
    match x {
        Value::Empty => String::new(),
        Value::Text(s) if s.is_empty() => String::new(),
        Value::Int(_) | Value::Float(_) => {
            let q = dec15(x.as_f64().unwrap()).round_dp_with_strategy(digits, RoundingStrategy::MidpointAwayFromZero);
            format!("{:.*}", digits as usize, q)
        }
        other => other.py_str(),
    }
}

pub fn excel_serial(dt: &NaiveDateTime) -> f64 {
    let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
    let d = *dt - base;
    let days = d.num_days();
    let secs = (d - chrono::Duration::days(days)).num_seconds();
    days as f64 + secs as f64 / 86400.0
}

enum Cmp<'a> {
    Num(f64),
    Str(std::borrow::Cow<'a, str>),
}

fn key<'a>(v: &'a Value, other_is_num: bool) -> Cmp<'a> {
    match v {
        Value::Empty => if other_is_num { Cmp::Num(0.0) } else { Cmp::Str("".into()) },
        Value::Int(i) => Cmp::Num(*i as f64),
        Value::Float(f) => Cmp::Num(*f),
        Value::Date(d) => Cmp::Num(excel_serial(d)),
        Value::Text(s) => Cmp::Str(s.as_str().into()),
        Value::Bool(b) => Cmp::Str(if *b { "True".into() } else { "False".into() }),
    }
}

/// VBA の Variant の比較（-1 / 0 / 1）。空は相手が数なら 0、文字なら "" として比べる。数と文字では数が小さい。
/// 文字どうしは大文字小文字を区別する（Option Compare Binary）。
pub fn variant_cmp(a: &Value, b: &Value) -> i32 {
    // Python 版と同じ順: a が空なら b が数かで決め、次に b が空なら a が数か（日時は数でない）で決める
    let ka = key(a, b.is_number());
    let a_isnum_for_b = if a.is_empty() { b.is_number() } else { a.is_number() };
    let kb = key(b, a_isnum_for_b);
    let ord = match (ka, kb) {
        (Cmp::Num(x), Cmp::Num(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        (Cmp::Num(_), Cmp::Str(_)) => Ordering::Less,
        (Cmp::Str(_), Cmp::Num(_)) => Ordering::Greater,
        (Cmp::Str(x), Cmp::Str(y)) => x.cmp(&y),
    };
    match ord {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

pub fn v_eq(a: &Value, b: &Value) -> bool {
    variant_cmp(a, b) == 0
}
pub fn v_le(a: &Value, b: &Value) -> bool {
    variant_cmp(a, b) <= 0
}
pub fn v_ge(a: &Value, b: &Value) -> bool {
    variant_cmp(a, b) >= 0
}
pub fn v_lt(a: &Value, b: &Value) -> bool {
    variant_cmp(a, b) < 0
}

/// 日時として読めれば日時。'2022-06-01 15:36:30'、'2022/6/1 15:36'、'2022-06-01' など。
pub fn parse_datetime(v: &Value) -> Option<NaiveDateTime> {
    match v {
        Value::Date(d) => Some(*d),
        Value::Text(s) => parse_datetime_str(s),
        _ => None,
    }
}

pub fn parse_datetime_str(s: &str) -> Option<NaiveDateTime> {
    let c = DT_RE.captures(s.trim())?;
    let n = |i: usize| c.get(i).map(|m| m.as_str().parse::<u32>().ok()).unwrap_or(Some(0));
    let (y, mo, d) = (c[1].parse::<i32>().ok()?, n(2)?, n(3)?);
    let (hh, mi, ss) = (n(4)?, n(5)?, n(6)?);
    NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(hh, mi, ss)
}

/// Excel のセルに貼った時と同じ型にする（空文字は空、数に見える文字は数、日時に見える文字は日時）。
pub fn excel_value(v: &Value) -> Value {
    let s = match v {
        Value::Text(s) => s,
        other => return other.clone(),
    };
    let t = s.trim();
    if t.is_empty() {
        return Value::Empty;
    }
    if NUM_RE.is_match(t) || COMMA_NUM_RE.is_match(t) {
        let t2 = t.replace(',', "");
        let Some(f) = py_float(&t2) else { return Value::Text(s.clone()) };
        if f.fract() == 0.0 && f.is_finite() && !t2.to_lowercase().contains('e') && !t2.contains('.') && f.abs() < 1e15 {
            return Value::Int(f as i64);
        }
        return Value::Float(f);
    }
    if let Some(dt) = parse_datetime_str(t) {
        return Value::Date(dt);
    }
    Value::Text(s.clone())
}

/// VBA の value Like "*needle*"。空は当たらない。
pub fn like_contains(value: &Value, needle: &str) -> bool {
    let s = match value {
        Value::Empty => return false,
        Value::Date(d) => d.format("%Y/%m/%d %H:%M:%S").to_string(),
        Value::Float(f) => pyfmt::g(*f),
        Value::Int(i) => i.to_string(),
        other => other.py_str(),
    };
    s.contains(needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn val_and_round() {
        assert_eq!(vba_val(&"12.5mm".into()), 12.5);
        assert_eq!(vba_val(&" 1 2 ".into()), 12.0);
        assert_eq!(vba_val(&"H14".into()), 0.0);
        assert_eq!(vba_val(&Value::Empty), 0.0);
        assert_eq!(vba_val(&"1e3".into()), 1000.0);
        assert_eq!(vba_val(&"1d3".into()), 1000.0);
        assert_eq!(vba_val(&"1e".into()), 1.0);
        assert_eq!(vba_round(1.005, 2), 1.01);
        assert_eq!(vba_round(2.675, 2), 2.68);
        assert_eq!(vba_round(-1.5, 0), -2.0);
        assert_eq!(format_fixed(&Value::Float(100.0), 3), "100.000");
        assert_eq!(format_fixed(&Value::Int(762), 2), "762.00");
    }

    #[test]
    fn compare_like_vba() {
        assert!(v_eq(&Value::Empty, &Value::Int(0)));
        assert!(v_eq(&Value::Empty, &"".into()));
        assert!(v_lt(&Value::Int(5), &"*".into()));
        assert!(v_eq(&Value::Int(5), &Value::Float(5.0)));
        assert!(v_lt(&"A".into(), &"a".into()));
        assert!(!v_eq(&"01".into(), &Value::Int(1)));
    }

    #[test]
    fn paste_conversion() {
        assert_eq!(excel_value(&"5083".into()), Value::Int(5083));
        assert_eq!(excel_value(&"01".into()), Value::Int(1));
        assert_eq!(excel_value(&"1,234".into()), Value::Int(1234));
        assert_eq!(excel_value(&"2.5".into()), Value::Float(2.5));
        assert_eq!(excel_value(&"1e3".into()), Value::Float(1000.0));
        assert_eq!(excel_value(&"  ".into()), Value::Empty);
        assert!(matches!(excel_value(&"2022-06-01 15:36:30".into()), Value::Date(_)));
        assert_eq!(excel_value(&"61S".into()), Value::Text("61S".into()));
    }
}
