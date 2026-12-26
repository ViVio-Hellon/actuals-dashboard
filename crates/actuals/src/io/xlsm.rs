//! 旧ブック（.xlsm / .xlsx）を読む（Python 版 actuals/xlsm.py を移したもの。移行と照合のため）。
//!
//! 読むのはセルの値（数式は保存されている計算結果）だけ。日付の表示形式のセルは日時にする。
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::Path;

use chrono::{Duration, NaiveDate};
use indexmap::IndexMap;
use once_cell::sync::Lazy;
use regex::Regex;

use crate::app::error::{AppError, Kind, Result};
use crate::core::columns as C;
use crate::core::conditions::{empty_row, ConditionSet, FIELDS, LEGACY_COUNT};
use crate::core::engine::Raw;
use crate::core::value::Value;

const M: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
const RNS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const PR: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const BUILTIN_DATE: [i64; 21] = [14, 15, 16, 17, 18, 19, 20, 21, 22, 45, 46, 47, 50, 51, 52, 53, 54, 55, 56, 57, 58];
static REF: Lazy<Regex> = Lazy::new(|| Regex::new(r"^([A-Z]+)(\d+)$").unwrap());
static STRIP: Lazy<Regex> = Lazy::new(|| Regex::new(r#""[^"]*"|\[[^\]]*\]|\\."#).unwrap());
static YMDH: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ymdh]").unwrap());

pub fn col_index(letters: &str) -> usize {
    letters.chars().fold(0, |n, ch| n * 26 + (ch as usize - 64))
}

fn bad(e: impl std::fmt::Display) -> AppError {
    AppError::new(Kind::Internal("BadZipFile".into()), format!("旧ブックを読めません: {e}"))
}

pub type Cells = BTreeMap<(usize, usize), Value>;

pub struct Workbook {
    files: HashMap<String, Vec<u8>>,
    shared: Vec<String>,
    date_styles: HashSet<usize>,
    pub sheets: IndexMap<String, String>,
    cache: std::cell::RefCell<HashMap<String, std::rc::Rc<Cells>>>,
}

fn is(n: &roxmltree::Node, ns: &str, name: &str) -> bool {
    n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == Some(ns)
}

fn child<'a, 'i>(n: roxmltree::Node<'a, 'i>, ns: &str, name: &str) -> Option<roxmltree::Node<'a, 'i>> {
    n.children().find(|c| is(c, ns, name))
}

impl Workbook {
    pub fn open(path: &Path) -> Result<Workbook> {
        let f = std::fs::File::open(path)?;
        let mut z = zip::ZipArchive::new(f).map_err(bad)?;
        let mut files = HashMap::new();
        for i in 0..z.len() {
            let mut e = z.by_index(i).map_err(bad)?;
            let name = e.name().to_string();
            if !name.ends_with(".xml") && !name.ends_with(".rels") {
                continue;
            }
            let mut b = Vec::new();
            e.read_to_end(&mut b)?;
            files.insert(name, b);
        }
        let mut wb = Workbook { files, shared: vec![], date_styles: HashSet::new(), sheets: IndexMap::new(), cache: Default::default() };
        wb.shared = wb.read_shared()?;
        wb.date_styles = wb.read_date_styles()?;
        wb.sheets = wb.read_sheet_map()?;
        Ok(wb)
    }

    fn text(&self, name: &str) -> Result<Option<String>> {
        match self.files.get(name) {
            None => Ok(None),
            Some(b) => Ok(Some(String::from_utf8_lossy(b).trim_start_matches('\u{feff}').to_string())),
        }
    }

    fn need(&self, name: &str) -> Result<String> {
        self.text(name)?.ok_or_else(|| AppError::new(Kind::Internal("KeyError".into()), format!("旧ブックに {name} がありません")))
    }

    fn read_shared(&self) -> Result<Vec<String>> {
        let Some(t) = self.text("xl/sharedStrings.xml")? else { return Ok(vec![]) };
        let doc = roxmltree::Document::parse(&t).map_err(bad)?;
        let mut out = Vec::new();
        for si in doc.root_element().children().filter(|c| is(c, M, "si")) {
            // ふりがな（rPh）の文字は値に含めない
            let mut s = String::new();
            for d in si.descendants().filter(|d| is(d, M, "t")) {
                if d.ancestors().any(|a| is(&a, M, "rPh")) {
                    continue;
                }
                s.push_str(d.text().unwrap_or(""));
            }
            out.push(s);
        }
        Ok(out)
    }

    fn read_date_styles(&self) -> Result<HashSet<usize>> {
        let t = self.need("xl/styles.xml")?;
        let doc = roxmltree::Document::parse(&t).map_err(bad)?;
        let root = doc.root_element();
        let mut custom: HashMap<i64, bool> = HashMap::new();
        if let Some(nfs) = child(root, M, "numFmts") {
            for nf in nfs.children().filter(|c| is(c, M, "numFmt")) {
                let code = STRIP.replace_all(nf.attribute("formatCode").unwrap_or(""), "").to_lowercase();
                let id: i64 = nf.attribute("numFmtId").and_then(|x| x.parse().ok()).unwrap_or(0);
                custom.insert(id, YMDH.is_match(&code) && !code.contains("0.0"));
            }
        }
        let mut out = HashSet::new();
        if let Some(xfs) = child(root, M, "cellXfs") {
            for (i, xf) in xfs.children().filter(|c| is(c, M, "xf")).enumerate() {
                let fid: i64 = xf.attribute("numFmtId").filter(|x| !x.is_empty()).and_then(|x| x.parse().ok()).unwrap_or(0);
                if BUILTIN_DATE.contains(&fid) || custom.get(&fid).copied().unwrap_or(false) {
                    out.insert(i);
                }
            }
        }
        Ok(out)
    }

    fn read_sheet_map(&self) -> Result<IndexMap<String, String>> {
        let wbt = self.need("xl/workbook.xml")?;
        let rt = self.need("xl/_rels/workbook.xml.rels")?;
        let wb = roxmltree::Document::parse(&wbt).map_err(bad)?;
        let rels = roxmltree::Document::parse(&rt).map_err(bad)?;
        let target: HashMap<String, String> = rels.root_element().children().filter(|c| is(c, PR, "Relationship"))
            .map(|r| (r.attribute("Id").unwrap_or("").to_string(), r.attribute("Target").unwrap_or("").to_string())).collect();
        let mut out = IndexMap::new();
        if let Some(sheets) = child(wb.root_element(), M, "sheets") {
            for s in sheets.children().filter(|c| is(c, M, "sheet")) {
                let rid = s.attribute((RNS, "id")).unwrap_or("");
                let t = target.get(rid).cloned().unwrap_or_default();
                let p = if !t.starts_with("xl/") { format!("xl/{}", t.trim_start_matches('/').replacen("xl/", "", 1)) } else { t };
                out.insert(s.attribute("name").unwrap_or("").to_string(), p);
            }
        }
        Ok(out)
    }

    pub fn cells(&self, sheet: &str) -> Result<std::rc::Rc<Cells>> {
        if let Some(c) = self.cache.borrow().get(sheet) {
            return Ok(c.clone());
        }
        let name = self.sheets.get(sheet).ok_or_else(|| AppError::new(Kind::Internal("KeyError".into()), format!("'{sheet}'")))?;
        let t = self.need(name)?;
        let doc = roxmltree::Document::parse(&t).map_err(bad)?;
        let mut out = Cells::new();
        let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
        for c in doc.descendants().filter(|d| is(d, M, "c")) {
            let Some(m) = REF.captures(c.attribute("r").unwrap_or("")) else { continue };
            let key = (m[2].parse::<usize>().unwrap_or(0), col_index(&m[1]));
            let t = c.attribute("t");
            if t == Some("inlineStr") {
                let s: String = c.descendants().filter(|d| is(d, M, "t")).map(|d| d.text().unwrap_or("")).collect();
                out.insert(key, Value::Text(s));
                continue;
            }
            let Some(v) = child(c, M, "v") else { continue };
            let Some(text) = v.text() else { continue };
            let val = match t {
                Some("s") => Value::Text(self.shared.get(text.trim().parse::<usize>().unwrap_or(usize::MAX)).cloned()
                    .ok_or_else(|| AppError::new(Kind::Internal("IndexError".into()), "list index out of range"))?),
                Some("str") | Some("e") => Value::Text(text.to_string()),
                Some("b") => Value::Bool(text == "1"),
                _ => {
                    let num: f64 = text.trim().parse().map_err(|_| AppError::new(Kind::ValueError, format!("could not convert string to float: '{text}'")))?;
                    let s: usize = c.attribute("s").filter(|x| !x.is_empty()).and_then(|x| x.parse().ok()).unwrap_or(0);
                    if self.date_styles.contains(&s) {
                        Value::Date(base + Duration::seconds(py_round(num * 86400.0)))
                    } else if num.fract() == 0.0 && num.abs() < 1e15 {
                        Value::Int(num as i64)
                    } else {
                        Value::Float(num)
                    }
                }
            };
            out.insert(key, val);
        }
        let rc = std::rc::Rc::new(out);
        self.cache.borrow_mut().insert(sheet.to_string(), rc.clone());
        Ok(rc)
    }

    pub fn value(&self, sheet: &str, row: usize, col: usize) -> Result<Value> {
        Ok(self.cells(sheet)?.get(&(row, col)).cloned().unwrap_or(Value::Empty))
    }

    pub fn max_row(&self, sheet: &str, col: Option<usize>) -> Result<usize> {
        Ok(self.cells(sheet)?.keys().filter(|(_, c)| col.map(|x| x == *c).unwrap_or(true)).map(|(r, _)| *r).max().unwrap_or(0))
    }
}

/// Python の round()（偶数丸め）
fn py_round(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 && (r as i64) % 2 != 0 {
        return (r - x.signum()) as i64;
    }
    r as i64
}

fn blank(v: &Value) -> bool {
    matches!(v, Value::Empty) || matches!(v, Value::Text(s) if s.is_empty())
}

// ---------- 旧ブックの各シート ----------
pub fn read_data_rows(wb: &Workbook, sheet: &str) -> Result<(Vec<String>, Vec<Raw>)> {
    let cells = wb.cells(sheet)?;
    let max_col = cells.keys().filter(|(r, _)| *r == 1).map(|(_, c)| *c).max().unwrap_or(0);
    let header: Vec<String> = (1..=max_col).map(|c| match cells.get(&(1, c)) {
        None => String::new(),
        Some(v) if is_falsy(v) => String::new(),
        Some(v) => v.py_str(),
    }).collect();
    let last = wb.max_row(sheet, Some(1))?;
    let mut rows = Vec::new();
    for r in 2..=last {
        let mut rec = Raw::new();
        for c in 1..=max_col {
            let h = &header[c - 1];
            if h.is_empty() {
                continue;
            }
            rec.insert(h.clone(), cells.get(&(r, c)).cloned().unwrap_or(Value::Empty));
        }
        if rec.get(C::LOT).map(blank).unwrap_or(true) {
            continue;
        }
        rows.push(rec);
    }
    Ok((header, rows))
}

/// Python の真偽（`x or ""`）
fn is_falsy(v: &Value) -> bool {
    match v {
        Value::Empty => true,
        Value::Bool(b) => !b,
        Value::Int(i) => *i == 0,
        Value::Float(f) => *f == 0.0,
        Value::Text(s) => s.is_empty(),
        Value::Date(_) => false,
    }
}

pub fn read_conditions(wb: &Workbook, sheet: &str) -> Result<ConditionSet> {
    let mut rows = Vec::new();
    for r in 5..20 {
        let mut row = empty_row();
        for (i, key) in FIELDS.iter().take(LEGACY_COUNT).enumerate() {
            let v = wb.value(sheet, r, 3 + i)?;
            row.set(key.0, if matches!(&v, Value::Text(s) if s.is_empty()) { Value::Empty } else { v });
        }
        rows.push(row);
    }
    let basis = |v: Value| -> String { if is_falsy(&v) { "製造".into() } else { v.py_str() } };
    let mut cs = ConditionSet::new(rows);
    cs.basis_main = basis(wb.value(sheet, 3, 5)?);
    cs.basis_not = basis(wb.value(sheet, 3, 15)?);
    Ok(cs)
}

/// 修正シート A 列（訂正用）を、同じ行の K 列（ロット番号）に結び付けて読む。
pub fn read_overrides(wb: &Workbook, sheet: &str) -> Result<IndexMap<String, Value>> {
    let cells = wb.cells(sheet)?;
    let mut out = IndexMap::new();
    // Python の dict はセルを読んだ順（行の順・左から）。BTreeMap の (行, 列) 順と同じ
    for ((r, c), v) in cells.iter() {
        if *c != 1 || *r < 2 || blank(v) {
            continue;
        }
        if let Some(lot) = cells.get(&(*r, 11)) {
            if !blank(lot) {
                out.insert(lot.py_str(), v.clone());
            }
        }
    }
    Ok(out)
}
