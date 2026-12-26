//! Python の json.dumps と同じ文字を書く（共有の SQLite に入れる JSON・設定ファイル・ログの出来事）。
//!
//! 共有の蓄積はロットの JSON を文字のまま比べて「変わったか」を決めるので、Python 版と 1 文字も違えない:
//! - ensure_ascii=False（日本語はそのまま。" \ と制御文字だけ逃がす）
//! - 小数は repr（2.0 → "2.0"、1e16 → "1e+16"）
//! - separators: 既定は ", " と ": "、compact は "," と ":"
//! - sort_keys
use serde_json::Value as J;

use crate::core::pyfmt::repr_float;

#[derive(Clone, Copy, Default)]
pub struct Opts {
    pub sort_keys: bool,
    pub compact: bool,
    pub indent: Option<usize>,
}

/// stores._dumps（sort_keys・compact）
pub fn dumps_sorted(v: &J) -> String {
    dumps(v, Opts { sort_keys: true, compact: true, indent: None })
}

/// json.dumps(v, ensure_ascii=False)
pub fn dumps_plain(v: &J) -> String {
    dumps(v, Opts::default())
}

/// json.dumps(v, ensure_ascii=False, indent=2)
pub fn dumps_indent(v: &J, n: usize) -> String {
    dumps(v, Opts { indent: Some(n), ..Default::default() })
}

pub fn dumps(v: &J, o: Opts) -> String {
    let mut s = String::new();
    write(&mut s, v, o, 0);
    s
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn num(n: &serde_json::Number) -> String {
    if let Some(i) = n.as_i64() {
        i.to_string()
    } else if let Some(u) = n.as_u64() {
        u.to_string()
    } else {
        let f = n.as_f64().unwrap_or(0.0);
        if f.is_nan() {
            "NaN".into()
        } else if f.is_infinite() {
            if f > 0.0 { "Infinity".into() } else { "-Infinity".into() }
        } else {
            repr_float(f)
        }
    }
}

fn write(s: &mut String, v: &J, o: Opts, level: usize) {
    let (item_sep, key_sep) = if o.compact { (",", ":") } else if o.indent.is_some() { (",", ": ") } else { (", ", ": ") };
    let nl = |s: &mut String, lv: usize| {
        if let Some(n) = o.indent {
            s.push('\n');
            s.push_str(&" ".repeat(n * lv));
        }
    };
    match v {
        J::Null => s.push_str("null"),
        J::Bool(b) => s.push_str(if *b { "true" } else { "false" }),
        J::Number(n) => s.push_str(&num(n)),
        J::String(x) => s.push_str(&quote(x)),
        J::Array(a) => {
            if a.is_empty() {
                s.push_str("[]");
                return;
            }
            s.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    s.push_str(item_sep);
                }
                nl(s, level + 1);
                write(s, x, o, level + 1);
            }
            nl(s, level);
            s.push(']');
        }
        J::Object(m) => {
            if m.is_empty() {
                s.push_str("{}");
                return;
            }
            let mut keys: Vec<&String> = m.keys().collect();
            if o.sort_keys {
                keys.sort();
            }
            s.push('{');
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    s.push_str(item_sep);
                }
                nl(s, level + 1);
                s.push_str(&quote(k));
                s.push_str(key_sep);
                write(s, &m[k.as_str()], o, level + 1);
            }
            nl(s, level);
            s.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_as_python() {
        // python -c "import json;print(json.dumps({'b':[1,2.0,None],'a':'日\"\n\x01'},ensure_ascii=False,sort_keys=True,separators=(',',':')))"
        let v = json!({"b": [1, 2.0, null], "a": "日\"\n\u{1}"});
        assert_eq!(dumps_sorted(&v), r#"{"a":"日\"\n\u0001","b":[1,2.0,null]}"#);
        assert_eq!(dumps_plain(&json!({"x": 1, "y": [true, "a"]})), r#"{"x": 1, "y": [true, "a"]}"#);
        assert_eq!(dumps_indent(&json!({"x": 1, "y": [], "z": {"k": 1e16}}), 2),
                   "{\n  \"x\": 1,\n  \"y\": [],\n  \"z\": {\n    \"k\": 1e+16\n  }\n}");
    }
}

/// Python の文字モードの書き込み（open(..., "w") / write_text）と同じ改行。Windows では \n を \r\n にする
pub fn text_mode(s: &str) -> String {
    if cfg!(windows) { s.replace('\n', "\r\n") } else { s.to_string() }
}
