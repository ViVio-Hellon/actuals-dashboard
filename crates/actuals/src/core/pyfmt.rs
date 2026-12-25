//! Python の書式（画面とログに出す文字を Python 版と同じにするため）。
//!
//! - repr_float:  str(1.5) → "1.5"、str(2.0) → "2.0"、str(1e16) → "1e+16"
//! - g / g_comma:  format(x, "g") / format(x, ",g")（有効 6 桁・後ろの 0 を落とす・大きい時は指数）
//! - fixed_comma: format(x, ",.1f") / format(x, ",.0f")
//! - int_comma:   format(n, ",")

/// 整数部に 3 桁ごとのカンマを入れる（"-1234567.5" → "-1,234,567.5"）
pub fn group(s: &str) -> String {
    let (sign, rest) = if let Some(r) = s.strip_prefix('-') { ("-", r) } else { ("", s) };
    let (int, frac) = match rest.find(|c: char| c == '.' || c == 'e') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}{frac}")
}

pub fn int_comma(n: i64) -> String {
    group(&n.to_string())
}

/// format(x, ".{d}f")（正しく丸めた値。Python と同じく、ちょうど半分は偶数側）
pub fn fixed(x: f64, d: usize) -> String {
    let s = format!("{:.*}", d, x);
    if s.starts_with('-') && s[1..].chars().all(|c| c == '0' || c == '.') {
        // Python は -0.0 を "-0.0" と書く。Rust も同じだが、丸めで 0 になった負の数も "-0" になるのは同じ
        return s;
    }
    s
}

pub fn fixed_comma(x: f64, d: usize) -> String {
    group(&fixed(x, d))
}

/// format(x, "g")（有効 6 桁）
pub fn g(x: f64) -> String {
    g_prec(x, 6)
}

pub fn g_comma(x: f64) -> String {
    group(&g(x))
}

pub fn g_prec(x: f64, p: usize) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let p = p.max(1);
    // 有効 p 桁に丸めた指数を、Rust の指数表記から読む（丸めで桁が上がる場合も正しく出る）
    let e = format!("{:.*e}", p - 1, x);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if exp < -4 || exp >= p as i32 {
        let m = strip_zeros(mant);
        let sign = if exp < 0 { "-" } else { "+" };
        format!("{m}e{sign}{:02}", exp.abs())
    } else {
        let decimals = (p as i32 - 1 - exp).max(0) as usize;
        strip_zeros(&format!("{:.*}", decimals, x))
    }
}

fn strip_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s.to_string()
    }
}

/// str(float) / repr(float)（最短で元に戻る桁。整数なら ".0" を付ける。1e16 以上・1e-4 未満は指数）
pub fn repr_float(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0.0".into() } else { "0.0".into() };
    }
    // 最短の桁（ryu 相当）を Rust の {:e} から取り、Python の repr の規則で並べ直す
    let e = format!("{:e}", x);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&exp) {
        let n = digits.len() as i32;
        if exp >= n - 1 {
            // 整数
            format!("{sign}{}{}.0", digits, "0".repeat((exp - (n - 1)) as usize))
        } else if exp >= 0 {
            let k = (exp + 1) as usize;
            format!("{sign}{}.{}", &digits[..k], &digits[k..])
        } else {
            format!("{sign}0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        }
    } else {
        let m = if digits.len() > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits.clone() };
        let es = if exp < 0 { "-" } else { "+" };
        format!("{sign}{m}e{es}{:02}", exp.abs())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_formats() {
        assert_eq!(g(2400.0), "2400");
        assert_eq!(g(0.5), "0.5");
        assert_eq!(g(1234567.0), "1.23457e+06");
        assert_eq!(g(0.0001), "0.0001");
        assert_eq!(g(0.00001), "1e-05");
        assert_eq!(g_comma(2400.0), "2,400");
        assert_eq!(g_comma(120.0), "120");
        assert_eq!(fixed_comma(1234567.25, 1), "1,234,567.2");
        assert_eq!(fixed_comma(20000.0, 0), "20,000");
        assert_eq!(int_comma(111469), "111,469");
        assert_eq!(repr_float(2.0), "2.0");
        assert_eq!(repr_float(423.31000000000006), "423.31000000000006");
        assert_eq!(repr_float(0.1), "0.1");
        assert_eq!(repr_float(1e16), "1e+16");
        assert_eq!(repr_float(0.00001), "1e-05");
        assert_eq!(repr_float(-2502.5), "-2502.5");
    }
}
