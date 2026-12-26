//! SymNavi の結果を、後段の TSV（UTF-8、1 行目が列名）にする・読む。窓を使わないので、どの OS でも試験できる。
//!
//! Python 版の actuals/symnavi/transform/tsv_reader.py・extract/symnavi.py の text_to_tsv・
//! transform/xls_reader.py の xls_to_tsv・extract/naviapi.py の norm_number / header_of / build_tsv を移したもの。
use std::path::Path;

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::Value as J;

use super::ExtractError;
use crate::app::logsetup;
use crate::io::{csvpy, xls};

const LOG_TSV: &str = "actuals.symnavi.transform.tsv_reader";
const LOG_EXT: &str = "actuals.symnavi.extract.symnavi";

#[derive(Debug)]
pub struct TsvFormatError(pub String);

/// Python の str.casefold（英字の大文字・小文字と ß を同じに）
fn casefold(s: &str) -> String {
    s.to_lowercase().replace('ß', "ss")
}

fn clean_header(name: &str, index: usize) -> String {
    let n = name.replace(['\r', '\n'], "");
    let n = n.trim();
    if n.is_empty() { format!("F{}", index + 1) } else { n.to_string() }
}

/// 列名の重複を _2, _3 … を付けて解く。SQLite は英字の大文字・小文字を区別しないので、それも重複とみなす
pub fn unique_columns(names: &[String]) -> Vec<String> {
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut out = Vec::new();
    for n in names {
        let key = casefold(n);
        let Some(&k0) = seen.get(&key) else {
            seen.insert(key, 1);
            out.push(n.clone());
            continue;
        };
        let mut k = k0;
        let cand = loop {
            k += 1;
            let c = format!("{n}_{k}");
            if !seen.contains_key(&casefold(&c)) {
                break c;
            }
        };
        seen.insert(key, k);
        seen.insert(casefold(&cand), 1);
        logsetup::warning(LOG_TSV, format!("列名が重なるため変えました: {n} → {cand}"));
        out.push(cand);
    }
    out
}

/// csv.reader(delimiter="\t", quoting=QUOTE_NONE) の 1 行ずつ（\r\n・\n・\r で切る。空の行は空のリスト）
fn tab_records(text: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let (line, next) = match rest.find(['\r', '\n']) {
            Some(i) => {
                let skip = if rest[i..].starts_with("\r\n") { 2 } else { 1 };
                (&rest[..i], &rest[i + skip..])
            }
            None => (rest, ""),
        };
        out.push(if line.is_empty() { vec![] } else { line.split('\t').map(String::from).collect() });
        rest = next;
    }
    out
}

/// 列名リストと行リスト（各行は文字列のリスト）を返す。短い行は空文字で埋め、長い行は切り詰める
pub fn read_tsv(path: &Path) -> Result<(Vec<String>, Vec<Vec<String>>), TsvFormatError> {
    let raw = std::fs::read(path).map_err(|e| TsvFormatError(format!("{}: {e}", path.display())))?;
    let raw = raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&raw);
    let text = std::str::from_utf8(raw).map_err(|e| TsvFormatError(format!("'utf-8' codec can't decode: {e}")))?;
    let mut recs = tab_records(text).into_iter();
    let Some(header) = recs.next() else { return Err(TsvFormatError(format!("TSV が空です: {}", path.display()))) };
    let columns = unique_columns(&header.iter().enumerate().map(|(i, h)| clean_header(h, i)).collect::<Vec<_>>());
    let n = columns.len();
    let mut rows = Vec::new();
    for mut r in recs {
        if r.is_empty() || (r.len() == 1 && r[0].is_empty()) {
            continue;
        }
        r.resize(n, String::new());
        rows.push(r);
    }
    Ok((columns, rows))
}

/// Python の str.splitlines()
pub fn splitlines(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        if matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{1c}' | '\u{1d}' | '\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}') {
            out.push(&s[start..i]);
            let mut end = i + c.len_utf8();
            if c == '\r' {
                if let Some((_, '\n')) = it.peek() {
                    it.next();
                    end += 1;
                }
            }
            start = end;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

/// Python の bytes.decode(enc, errors="replace")（cp932 は Windows の Shift-JIS）
pub fn decode(raw: &[u8], encoding: &str) -> String {
    if encoding.eq_ignore_ascii_case("utf-8") {
        String::from_utf8_lossy(raw).to_string()
    } else {
        encoding_rs::SHIFT_JIS.decode_without_bom_handling(raw).0.to_string()
    }
}

fn clean_cell(c: &str) -> String {
    c.replace(['\t', '\r', '\n'], " ")
}

fn write_rows(dst: &Path, rows: &[Vec<String>]) -> std::io::Result<()> {
    let mut s = String::new();
    for r in rows {
        s.push_str(&r.iter().map(|c| clean_cell(c)).collect::<Vec<_>>().join("\t"));
        s.push('\n');
    }
    std::fs::write(dst, s)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

/// Python の repr(str)（引用符の選び方・逃がし方も同じ）
pub fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
    let mut o = String::new();
    o.push(q);
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if c == q => {
                o.push('\\');
                o.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => o.push_str(&format!("\\x{:02x}", c as u32)),
            c if !py_printable(c) => {
                let n = c as u32;
                if n <= 0xff { o.push_str(&format!("\\x{n:02x}")) } else if n <= 0xffff { o.push_str(&format!("\\u{n:04x}")) } else { o.push_str(&format!("\\U{n:08x}")) }
            }
            c => o.push(c),
        }
    }
    o.push(q);
    o
}

/// Python の str.isprintable にあたる（区切り・制御・未割り当ての主なもの。ASCII の空白は印字できる扱い）
fn py_printable(c: char) -> bool {
    let n = c as u32;
    !matches!(n, 0x80..=0xa0 | 0xad | 0x1680 | 0x2000..=0x200f | 0x2028..=0x202f | 0x205f..=0x2064 | 0x3000 | 0xd800..=0xdfff | 0xfeff | 0xfff9..=0xfffb | 0xe000..=0xf8ff)
}

/// Python の str(list)（ログに出す表題の行）
fn py_list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|s| py_repr(s)).collect::<Vec<_>>().join(", "))
}

/// SymNavi が保存したタブ区切り / CSV テキスト（Shift-JIS）を、後段の TSV にする。
/// SymNavi のオプションで「表題」「脚注」を出す設定だと、表の前後に 1 列だけの行が付くので除く
pub fn text_to_tsv(src: &Path, dst: &Path, fmt: &str, encoding: &str) -> Result<(usize, usize), ExtractError> {
    let raw = std::fs::read(src).map_err(|e| ExtractError::new(format!("{}: {e}", src.display()), ""))?;
    if raw[..raw.len().min(4096)].contains(&0) {
        return Err(ExtractError::new(format!("SymNavi の結果がテキストではありません（{}、先頭 {}）", file_name(src), hex(&raw[..raw.len().min(8)])), "TSV-001"));
    }
    let text = match raw.strip_prefix(b"\xef\xbb\xbf") {
        Some(r) => String::from_utf8_lossy(r).to_string(),
        None => decode(&raw, encoding),
    };
    let rows: Vec<Vec<String>> = if fmt == "CSV" {
        csvpy::read(&text, ',')
    } else {
        splitlines(&text).into_iter().map(|l| l.split('\t').map(String::from).collect()).collect()
    };
    let rows: Vec<Vec<String>> = rows.into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect();
    if rows.is_empty() {
        return Err(ExtractError::new(format!("SymNavi の保存結果が空です: {}", src.display()), "TSV-001"));
    }
    let width = rows.iter().take(50).map(|r| r.len()).max().unwrap_or(0);
    let head = rows.iter().position(|r| r.len() == width).unwrap_or(0);
    if head > 0 {
        let skipped: Vec<String> = rows[..head].iter().map(|r| r.join(" ").chars().take(60).collect()).collect();
        logsetup::info(LOG_EXT, format!("表の前の {head} 行を読み飛ばしました（表題とみなす）: {}", py_list(&skipped)));
    }
    let mut body: Vec<Vec<String>> = rows[head..].to_vec();
    let mut tail = 0;
    while width > 1 && body.len() > 1 && body.last().map(|r| r.len()) == Some(1) {
        body.pop();
        tail += 1;
    }
    if tail > 0 {
        logsetup::info(LOG_EXT, format!("表の後ろの {tail} 行を読み飛ばしました（脚注とみなす）"));
    }
    write_rows(dst, &body).map_err(|e| ExtractError::new(format!("{}: {e}", dst.display()), ""))?;
    Ok((body.len() - 1, width))
}

/// xls の 1 シートを、後段の TSV にする。戻り値は (データ行数, 列数, シート名)
pub fn xls_to_tsv(src: &Path, dst: &Path, sheet: &str) -> Result<(usize, usize, String), xls::XlsFormatError> {
    let (name, rows) = xls::read_xls(src, sheet)?;
    let rows: Vec<Vec<String>> = rows.into_iter().filter(|r| r.iter().any(|c| !c.trim().is_empty())).collect();
    if rows.is_empty() {
        return Err(xls::XlsFormatError(format!("シート「{name}」にデータがありません")));
    }
    write_rows(dst, &rows).map_err(|e| xls::XlsFormatError(format!("{}: {e}", dst.display())))?;
    Ok((rows.len() - 1, rows[0].len(), name))
}

// ---------------------------------------------------------------- 拡張 API の結果
#[derive(Debug)]
pub struct NaviApiError(pub String);

/// 先頭が 0 の数字の並び（コード・番号。例 0012、001.50）は数ではないので変えない
static DEC: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(?:-?(?:0|[1-9]\d*|[1-9]\d{0,2}(?:,\d{3})+)(?:\.\d+)?)$").unwrap());

/// 表示用の書式の数（35.000 / 1220.00 / 1,234.50）を、xls と同じ形（35 / 1220 / 1234.5）にする。数でなければそのまま
pub fn norm_number(v: &str) -> String {
    let t = v.trim();
    if t.is_empty() || !DEC.is_match(t) {
        return v.to_string();
    }
    let mut t = t.replace(',', "");
    if t.contains('.') {
        t = t.trim_end_matches('0').trim_end_matches('.').to_string();
    }
    if t == "-0" || t.is_empty() {
        t = "0".into();
    }
    t
}

fn py_int(v: Option<&J>, default: i64) -> i64 {
    match v {
        None | Some(J::Null) => default,
        Some(J::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0).trunc() as i64),
        Some(J::String(s)) => s.trim().parse().unwrap_or(default),
        Some(J::Bool(b)) => *b as i64,
        _ => default,
    }
}

fn truthy(v: Option<&J>) -> bool {
    match v {
        None | Some(J::Null) => false,
        Some(J::Bool(b)) => *b,
        Some(J::Number(n)) => n.as_f64() != Some(0.0),
        Some(J::String(s)) => !s.is_empty(),
        Some(J::Array(a)) => !a.is_empty(),
        Some(J::Object(o)) => !o.is_empty(),
    }
}

/// API の行の列名。実機の 4 本では、管理ポイント（種類 1）の後にデータ項目（種類 4）が、行の列と同じ順に並んだ
pub fn header_of(job: &J) -> Vec<String> {
    let cols: Vec<&J> = job.get("cols").and_then(|c| c.as_array()).map(|a| a.iter().filter(|c| c.is_object()).collect()).unwrap_or_default();
    let name = |c: &J| if truthy(c.get("name")) { logsetup::py_str(&c["name"]) } else { String::new() };
    let pick = |what: &str, kind: i64| cols.iter().filter(|c| c.get("what") == Some(&J::String(what.into())) && py_int(c.get("kind"), -1) == kind).map(|c| name(c)).collect::<Vec<_>>();
    let mut h = pick("cp", 1);
    h.extend(pick("di", 4));
    h
}

/// Python の Path.read_text(encoding="utf-8")（改行は \n にそろう）
fn read_text_universal(p: &Path) -> std::io::Result<String> {
    let b = std::fs::read(p)?;
    let s = std::str::from_utf8(&b).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(s.replace("\r\n", "\n").replace('\r', "\n"))
}

/// API の結果を、今の方式と同じ形の TSV（UTF-8、1 行目が列名、数は xls と同じ書き方）にする。
/// 列名の数・行数が合わなければ NaviApiError（その RNE は今の方式で取り出し直す）
pub fn build_tsv(job: &J, dst: &Path) -> Result<(usize, usize), NaviApiError> {
    if !truthy(job.get("ok")) {
        return Err(NaviApiError(format!("拡張 API で取り出せませんでした: {}", job.get("error").map(logsetup::py_str).unwrap_or_else(|| "None".into()))));
    }
    let fields = if truthy(job.get("fields")) { py_int(job.get("fields"), 0) } else { 0 };
    let header = header_of(job);
    if fields <= 0 || header.len() as i64 != fields || header.iter().any(|h| h.is_empty()) {
        return Err(NaviApiError(format!("列名を決められません（列 {fields} 個、名前 {} 個）", header.len())));
    }
    let out = job.get("out").map(logsetup::py_str).unwrap_or_else(|| "None".into());
    let text = read_text_universal(Path::new(&out)).map_err(|e| NaviApiError(format!("{out}: {e}")))?;
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    let want = if truthy(job.get("records")) { py_int(job.get("records"), -1) } else { -1 };
    if want >= 0 && lines.len() as i64 != want {
        return Err(NaviApiError(format!("行数が合いません（件数 {}、読めた行 {}）", comma(want), comma(lines.len() as i64))));
    }
    let mut s = header.iter().map(|h| h.replace('\t', " ")).collect::<Vec<_>>().join("\t");
    s.push('\n');
    for (n, line) in lines.iter().enumerate() {
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() as i64 != fields {
            return Err(NaviApiError(format!("{} 行目の列の数が {} 個です（{fields} 個のはず）", n + 1, cells.len())));
        }
        s.push_str(&cells.iter().map(|c| norm_number(&c.replace("\\r", " ").replace("\\n", " "))).collect::<Vec<_>>().join("\t"));
        s.push('\n');
    }
    std::fs::write(dst, s).map_err(|e| NaviApiError(format!("{}: {e}", dst.display())))?;
    Ok((lines.len(), fields as usize))
}

/// Python の f"{n:,}"
pub fn comma(n: i64) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}
