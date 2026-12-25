//! セルの値（Python 版の「何でも入る値」: None / int / float / str / datetime / bool）。
//!
//! 旧 VBA の Variant と同じく、空・数・文字・日時を区別して比べる（vba.rs）。数は整数と小数を分けて持つ
//! （"01" を 1 にする・JSON で 100 と 100.0 を書き分ける、など Python 版と同じ形にするため）。
use chrono::NaiveDateTime;
use serde_json::Value as J;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Empty,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Date(NaiveDateTime),
}

impl Value {
    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }

    /// Python の is_number（bool は数に入れない）
    pub fn is_number(&self) -> bool {
        matches!(self, Value::Int(_) | Value::Float(_))
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn text(s: impl Into<String>) -> Value {
        Value::Text(s.into())
    }

    pub fn is_star(&self) -> bool {
        matches!(self, Value::Text(s) if s == "*")
    }

    /// Python の str()（表示・文字としての比較に使う）
    pub fn py_str(&self) -> String {
        match self {
            Value::Empty => "None".into(),
            Value::Bool(b) => if *b { "True".into() } else { "False".into() },
            Value::Int(i) => i.to_string(),
            Value::Float(f) => crate::core::pyfmt::repr_float(*f),
            Value::Text(s) => s.clone(),
            Value::Date(d) => d.format("%Y-%m-%d %H:%M:%S").to_string(),
        }
    }

    /// JSON（Python の json と同じ形）から。日時は文字のまま（Python 版も JSON からは文字で読む）
    pub fn from_json(j: &J) -> Value {
        match j {
            J::Null => Value::Empty,
            J::Bool(b) => Value::Bool(*b),
            J::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else {
                    Value::Float(n.as_f64().unwrap_or(0.0))
                }
            }
            J::String(s) => Value::Text(s.clone()),
            other => Value::Text(other.to_string()),
        }
    }

    pub fn to_json(&self) -> J {
        match self {
            Value::Empty => J::Null,
            Value::Bool(b) => J::Bool(*b),
            Value::Int(i) => J::from(*i),
            Value::Float(f) => serde_json::Number::from_f64(*f).map(J::Number).unwrap_or(J::Null),
            Value::Text(s) => J::String(s.clone()),
            Value::Date(d) => J::String(d.format("%Y-%m-%d %H:%M:%S").to_string()),
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Text(s.to_string())
    }
}
impl From<i64> for Value {
    fn from(i: i64) -> Value {
        Value::Int(i)
    }
}
impl From<f64> for Value {
    fn from(f: f64) -> Value {
        Value::Float(f)
    }
}
