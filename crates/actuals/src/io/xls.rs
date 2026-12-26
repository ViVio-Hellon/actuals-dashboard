//! Excel 97-2003（.xls、BIFF8）を読む（Python 版 actuals/vendor/xls_reader.py ＝ RNEConverter の
//! app/transform/xls_reader.py をそのまま移したもの）。
//!
//! 読むのは 1 枚のシート（既定 Page1。無ければ先頭）の値だけ。対応するセル:
//!   文字（共有文字列 LABELSST、LABEL、RSTRING）、数値（NUMBER、RK、MULRK）、数式の結果（FORMULA + STRING）、
//!   真偽・エラー（BOOLERR）。空セルは空文字。
//! 日付の表示形式のセルは "YYYY-MM-DD HH:MM:SS"（時刻が 0 なら "YYYY-MM-DD"）にする。
//! 整数の数値は "12"、小数は有効 15 桁の文字にする（Excel で表示される値に近い）。
//! ファイルの入れ物（OLE 複合ファイル）と BIFF8 のレコードの仕様は、Microsoft の [MS-CFB] / [MS-XLS] による。
use std::collections::{HashMap, HashSet};
use std::path::Path;

use chrono::{Duration, NaiveDate};
use once_cell::sync::Lazy;
use regex::Regex;

use crate::core::pyfmt;

pub const OLE_MAGIC: &[u8; 8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;

#[derive(Debug, Clone, PartialEq)]
pub struct XlsFormatError(pub String);

impl std::fmt::Display for XlsFormatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

type R<T> = std::result::Result<T, XlsFormatError>;

fn err<T>(m: &str) -> R<T> {
    Err(XlsFormatError(m.into()))
}

pub fn is_xls(path: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 8];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut b)).map(|_| &b == OLE_MAGIC).unwrap_or(false)
}

// ---- 小さな読み出し（範囲外は Python の struct.error と同じく壊れたファイル扱い）
fn u16_at(d: &[u8], off: usize) -> R<u16> {
    d.get(off..off + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(|| XlsFormatError("ファイルが壊れています（短い）".into()))
}

fn u32_at(d: &[u8], off: usize) -> R<u32> {
    d.get(off..off + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or_else(|| XlsFormatError("ファイルが壊れています（短い）".into()))
}

fn f64_at(d: &[u8], off: usize) -> R<f64> {
    d.get(off..off + 8).map(|b| f64::from_le_bytes(b.try_into().unwrap())).ok_or_else(|| XlsFormatError("ファイルが壊れています（短い）".into()))
}

fn u8_at(d: &[u8], off: usize) -> R<u8> {
    d.get(off).copied().ok_or_else(|| XlsFormatError("ファイルが壊れています（短い）".into()))
}

fn slice(d: &[u8], a: usize, b: usize) -> &[u8] {
    let a = a.min(d.len());
    &d[a..b.min(d.len()).max(a)]
}

fn utf16(b: &[u8]) -> String {
    let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&u)
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

// ---------------- OLE 複合ファイル ----------------
fn ole_stream(data: &[u8], names: &[&str]) -> R<Vec<u8>> {
    if data.len() < 8 || &data[..8] != OLE_MAGIC {
        return err("Excel 97-2003 のファイルではありません");
    }
    let sector_shift = u16_at(data, 0x1E)?;
    let mini_shift = u16_at(data, 0x20)?;
    let ssize = 1usize << sector_shift;
    let msize = 1usize << mini_shift;
    let n_fat = u32_at(data, 0x2C)? as usize;
    let first_dir = u32_at(data, 0x30)?;
    let mini_cutoff = u32_at(data, 0x38)?;
    let first_minifat = u32_at(data, 0x3C)?;
    let n_minifat = u32_at(data, 0x40)?;
    let first_difat = u32_at(data, 0x44)?;
    let n_difat = u32_at(data, 0x48)?;

    let sector = |sid: u32| -> &[u8] {
        let off = (sid as usize + 1) * ssize;
        slice(data, off, off + ssize)
    };
    let words = |b: &[u8]| -> Vec<u32> { b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect() };

    let mut difat: Vec<u32> = (0..109).map(|i| u32_at(data, 0x4C + 4 * i)).collect::<R<_>>()?;
    let mut sid = first_difat;
    for _ in 0..n_difat {
        if sid == ENDOFCHAIN || sid == FREESECT {
            break;
        }
        let vals = words(sector(sid));
        if vals.len() != ssize / 4 {
            return err("ファイルが壊れています（DIFAT）");
        }
        difat.extend_from_slice(&vals[..vals.len() - 1]);
        sid = vals[vals.len() - 1];
    }
    let mut fat: Vec<u32> = Vec::new();
    for &s in difat.iter().take(n_fat) {
        if s == ENDOFCHAIN || s == FREESECT {
            continue;
        }
        let vals = words(sector(s));
        if vals.len() != ssize / 4 {
            return err("ファイルが壊れています（FAT）");
        }
        fat.extend(vals);
    }

    let chain = |start: u32, table: &[u32], limit: usize| -> R<Vec<u32>> {
        let mut out = Vec::new();
        let mut s = start;
        while s != ENDOFCHAIN && s != FREESECT && out.len() < limit {
            if s as usize >= table.len() {
                return err("ファイルが壊れています（セクタの鎖）");
            }
            out.push(s);
            s = table[s as usize];
        }
        Ok(out)
    };
    let big_limit = data.len() / ssize + 1;
    let read_big = |start: u32, size: usize| -> R<Vec<u8>> {
        let mut out = Vec::new();
        for s in chain(start, &fat, big_limit)? {
            out.extend_from_slice(sector(s));
        }
        out.truncate(size);
        Ok(out)
    };

    let mut dir_bytes = Vec::new();
    for s in chain(first_dir, &fat, big_limit)? {
        dir_bytes.extend_from_slice(sector(s));
    }
    let mut entries: Vec<(String, u8, u32, u32)> = Vec::new();
    let mut i = 0;
    while i + 127 < dir_bytes.len() {
        let e = &dir_bytes[i..i + 128];
        let name_len = u16::from_le_bytes([e[0x40], e[0x41]]) as usize;
        let name = utf16(&e[..name_len.saturating_sub(2).min(64)]);
        let etype = e[0x42];
        let start = u32::from_le_bytes(e[0x74..0x78].try_into().unwrap());
        let size = u32::from_le_bytes(e[0x78..0x7C].try_into().unwrap());
        entries.push((name, etype, start, size));
        i += 128;
    }
    if entries.is_empty() {
        return err("ファイルが壊れています（ディレクトリが空）");
    }
    let root = entries[0].clone();
    let Some(target) = entries.iter().find(|e| e.1 == 2 && names.contains(&e.0.as_str())) else {
        return err("Excel のブックが入っていません（Workbook が見つかりません）");
    };
    let (start, size) = (target.2, target.3);
    if size >= mini_cutoff {
        return read_big(start, size as usize);
    }
    let mini_stream = read_big(root.2, root.3 as usize)?;
    let mut minifat: Vec<u32> = Vec::new();
    if n_minifat > 0 {
        let mf = read_big(first_minifat, n_minifat as usize * ssize)?;
        minifat = words(&mf);
    }
    let mut out = Vec::new();
    for s in chain(start, &minifat, minifat.len() + 1)? {
        let a = s as usize * msize;
        out.extend_from_slice(slice(&mini_stream, a, a + msize));
    }
    out.truncate(size as usize);
    Ok(out)
}

// ---------------- BIFF8 ----------------
/// SST などが CONTINUE レコードにまたがる時の読み手。文字の途中で次の塊に移る時は、
/// 塊の先頭 1 バイトが「その先の文字が 2 バイトか」を表す（[MS-XLS] 2.5.293）。
struct Segments<'a> {
    parts: Vec<&'a [u8]>,
    i: usize,
    pos: usize,
}

impl<'a> Segments<'a> {
    fn need(&mut self) -> R<()> {
        while self.i < self.parts.len() && self.pos >= self.parts[self.i].len() {
            self.i += 1;
            self.pos = 0;
        }
        if self.i >= self.parts.len() {
            return err("文字列の表が途中で終わっています");
        }
        Ok(())
    }

    fn take(&mut self, mut n: usize) -> R<Vec<u8>> {
        let mut out = Vec::new();
        while n > 0 {
            self.need()?;
            let p = self.parts[self.i];
            let chunk = slice(p, self.pos, self.pos + n);
            out.extend_from_slice(chunk);
            self.pos += chunk.len();
            n -= chunk.len();
        }
        Ok(out)
    }

    fn chars(&mut self, mut cch: usize, mut high: bool) -> R<String> {
        let mut out = String::new();
        while cch > 0 {
            // 文字が今の塊の終わりちょうどから始まる時も、次の塊の先頭には文字幅の 1 バイトがある（xlrd と同じ扱い）
            if self.i >= self.parts.len() {
                return err("文字列の表が途中で終わっています");
            }
            let p = self.parts[self.i];
            let width = if high { 2 } else { 1 };
            let avail = p.len().saturating_sub(self.pos) / width;
            if avail == 0 {
                self.i += 1;
                self.pos = 0;
                if self.i >= self.parts.len() || self.parts[self.i].is_empty() {
                    return err("文字列の表が途中で終わっています");
                }
                high = self.parts[self.i][0] & 1 != 0;
                self.pos = 1;
                continue;
            }
            let n = cch.min(avail);
            let raw = &p[self.pos..self.pos + n * width];
            out.push_str(&if high { utf16(raw) } else { latin1(raw) });
            self.pos += n * width;
            cch -= n;
        }
        Ok(out)
    }
}

/// XLUnicodeString（len_bytes=2）/ ShortXLUnicodeString（1）。戻り値は (文字列, 次の位置)。
fn unicode_string(buf: &[u8], off: usize, len_bytes: usize) -> R<(String, usize)> {
    let cch = if len_bytes == 1 { u8_at(buf, off)? as usize } else { u16_at(buf, off)? as usize };
    let mut off = off + len_bytes;
    let flags = u8_at(buf, off)?;
    off += 1;
    let high = flags & 1 != 0;
    let n = cch * if high { 2 } else { 1 };
    let raw = slice(buf, off, off + n);
    let s = if high { utf16(raw) } else { latin1(raw) };
    Ok((s, off + n))
}

fn parse_sst(parts: Vec<&[u8]>) -> R<Vec<String>> {
    let mut seg = Segments { parts, i: 0, pos: 0 };
    let head = seg.take(8)?;
    let unique = u32::from_le_bytes(head[4..8].try_into().unwrap());
    let mut out = Vec::new();
    for _ in 0..unique {
        let b = seg.take(2)?;
        let cch = u16::from_le_bytes([b[0], b[1]]) as usize;
        let flags = seg.take(1)?[0];
        let runs = if flags & 0x08 != 0 { let b = seg.take(2)?; u16::from_le_bytes([b[0], b[1]]) as usize } else { 0 };
        let ext = if flags & 0x04 != 0 { let b = seg.take(4)?; u32::from_le_bytes(b[..4].try_into().unwrap()) as usize } else { 0 };
        out.push(seg.chars(cch, flags & 1 != 0)?);
        if runs > 0 {
            seg.take(4 * runs)?;
        }
        if ext > 0 {
            seg.take(ext)?;
        }
    }
    Ok(out)
}

fn rk(v: u32) -> f64 {
    let val: f64 = if v & 0x02 != 0 {
        let mut n = (v >> 2) as i64;
        if n & 0x2000_0000 != 0 {
            n -= 0x4000_0000;
        }
        n as f64
    } else {
        f64::from_bits(((v & 0xFFFF_FFFC) as u64) << 32)
    };
    if v & 0x01 != 0 { val / 100.0 } else { val }
}

static DATE_STRIP: Lazy<Regex> = Lazy::new(|| Regex::new(r#""[^"]*"|\\.|\[[^\]]*\]"#).unwrap());
static DATE_CHARS: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)[ymdhs]").unwrap());

fn is_date_format(fmt: &str) -> bool {
    let f = DATE_STRIP.replace_all(fmt, "");
    DATE_CHARS.is_match(&f) && !fmt.contains("General")
}

/// Python の datetime(1899,12,30) + timedelta(days=v) をマイクロ秒で丸めてから、秒に四捨五入
pub fn excel_date(v: f64) -> String {
    let base = NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
    let us = py_timedelta_days_us(v);
    let mut d = base + Duration::microseconds(us);
    let micro = d.and_utc().timestamp_subsec_micros();
    d -= Duration::microseconds(micro as i64);
    if micro >= 500_000 {
        d += Duration::seconds(1);
    }
    if (v - v.round()).abs() < 1e-9 { d.format("%Y-%m-%d").to_string() } else { d.format("%Y-%m-%d %H:%M:%S").to_string() }
}

/// timedelta(days=float) のマイクロ秒（Python は日・秒・マイクロ秒に分けて、端数を偶数丸めする）
fn py_timedelta_days_us(days: f64) -> i64 {
    // CPython: dayfrac, days = modf(days); 秒に直した端数を、さらに秒と端数に分け、最後にマイクロ秒を round（偶数丸め）
    let whole_days = days.trunc();
    let dayfrac = days - whole_days;
    let daysecondsfrac_total = dayfrac * 86400.0;
    let dayseconds_whole = daysecondsfrac_total.trunc();
    let secfrac = daysecondsfrac_total - dayseconds_whole;
    let us = round_half_even(secfrac * 1e6);
    (whole_days as i64) * 86_400_000_000 + (dayseconds_whole as i64) * 1_000_000 + us
}

fn round_half_even(x: f64) -> i64 {
    let r = x.round();
    if (x - x.trunc()).abs() == 0.5 {
        let t = x.trunc();
        return if (t as i64) % 2 == 0 { t as i64 } else { r as i64 };
    }
    r as i64
}

pub fn num_text(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        return format!("{}", v as i64);
    }
    pyfmt::g_prec(v, 15)
}

const BUILTIN_DATE: [u16; 12] = [14, 15, 16, 17, 18, 19, 20, 21, 22, 45, 46, 47];

/// (読んだシート名, 行のリスト)。行は文字のリストで、短い行は空文字で埋める。
pub fn read_xls(path: &Path, sheet: &str) -> R<(String, Vec<Vec<String>>)> {
    let data = std::fs::read(path).map_err(|e| XlsFormatError(e.to_string()))?;
    read_xls_data(&data, sheet)
}

pub fn read_xls_data(data: &[u8], sheet: &str) -> R<(String, Vec<Vec<String>>)> {
    let wb = ole_stream(data, &["Workbook", "Book"])?;
    let mut records: Vec<(usize, u16, &[u8])> = Vec::new();
    let mut pos = 0;
    while pos + 4 <= wb.len() {
        let rid = u16::from_le_bytes([wb[pos], wb[pos + 1]]);
        let ln = u16::from_le_bytes([wb[pos + 2], wb[pos + 3]]) as usize;
        records.push((pos, rid, slice(&wb, pos + 4, pos + 4 + ln)));
        pos += 4 + ln;
    }
    let mut sheets: Vec<(String, usize)> = Vec::new();
    let mut sst: Vec<String> = Vec::new();
    let mut formats: HashMap<u16, String> = HashMap::new();
    let mut xf_fmt: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < records.len() {
        let (_, rid, d) = records[i];
        match rid {
            0x0085 => {
                let spos = u32_at(d, 0)? as usize;
                let (name, _) = unicode_string(d, 6, 1)?;
                if u8_at(d, 5)? == 0 {
                    sheets.push((name, spos));
                }
            }
            0x00FC => {
                let mut parts = vec![d];
                while i + 1 < records.len() && records[i + 1].1 == 0x003C {
                    i += 1;
                    parts.push(records[i].2);
                }
                sst = parse_sst(parts)?;
            }
            0x041E => {
                let ifmt = u16_at(d, 0)?;
                formats.insert(ifmt, unicode_string(d, 2, 2)?.0);
            }
            0x00E0 => xf_fmt.push(u16_at(d, 2)?),
            0x000A => break,
            _ => {}
        }
        i += 1;
    }
    if sheets.is_empty() {
        return err("ワークシートがありません");
    }
    let chosen = sheets.iter().find(|s| s.0 == sheet)
        .or_else(|| sheets.iter().find(|s| s.0.to_lowercase() == sheet.to_lowercase()))
        .unwrap_or(&sheets[0]).clone();
    let date_xf: HashSet<usize> = xf_fmt.iter().enumerate()
        .filter(|(_, f)| BUILTIN_DATE.contains(f) || formats.get(f).map(|s| is_date_format(s)).unwrap_or(false))
        .map(|(i, _)| i).collect();
    let num = |xf: u16, v: f64| -> String {
        if date_xf.contains(&(xf as usize)) && (0.0..2958466.0).contains(&v) { excel_date(v) } else { num_text(v) }
    };

    let mut cells: HashMap<(usize, usize), String> = HashMap::new();
    let Some(start) = records.iter().position(|r| r.0 == chosen.1) else {
        return err("ファイルが壊れています（シートの位置）");
    };
    let mut pending: Option<(usize, usize)> = None;
    for &(_, rid, d) in &records[start + 1..] {
        match rid {
            0x000A => break,
            0x00FD => {
                let (r, c) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize);
                let isst = u32_at(d, 6)? as usize;
                cells.insert((r, c), sst.get(isst).cloned().unwrap_or_default());
            }
            0x0203 => {
                let (r, c, xf) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize, u16_at(d, 4)?);
                cells.insert((r, c), num(xf, f64_at(d, 6)?));
            }
            0x027E => {
                let (r, c, xf) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize, u16_at(d, 4)?);
                cells.insert((r, c), num(xf, rk(u32_at(d, 6)?)));
            }
            0x00BD => {
                let (r, c0) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize);
                let n = d.len().saturating_sub(6) / 6;
                for k in 0..n {
                    let xf = u16_at(d, 4 + 6 * k)?;
                    let v = u32_at(d, 6 + 6 * k)?;
                    cells.insert((r, c0 + k), num(xf, rk(v)));
                }
            }
            0x0204 | 0x00D6 => {
                let (r, c) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize);
                cells.insert((r, c), unicode_string(d, 6, 2)?.0);
            }
            0x0006 => {
                let (r, c, xf) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize, u16_at(d, 4)?);
                let res = slice(d, 6, 14);
                if res.len() < 8 {
                    return err("ファイルが壊れています（数式）");
                }
                if res[6] == 0xFF && res[7] == 0xFF {
                    match res[0] {
                        0 => pending = Some((r, c)),
                        1 => { cells.insert((r, c), if res[2] != 0 { "TRUE".into() } else { "FALSE".into() }); }
                        _ => { cells.insert((r, c), String::new()); }
                    }
                } else {
                    cells.insert((r, c), num(xf, f64::from_le_bytes(res.try_into().unwrap())));
                }
            }
            0x0207 if pending.is_some() => {
                cells.insert(pending.take().unwrap(), unicode_string(d, 0, 2)?.0);
            }
            0x0205 => {
                let (r, c) = (u16_at(d, 0)? as usize, u16_at(d, 2)? as usize);
                let (val, e) = (u8_at(d, 6)?, u8_at(d, 7)?);
                cells.insert((r, c), if e != 0 { String::new() } else if val != 0 { "TRUE".into() } else { "FALSE".into() });
            }
            _ => {}
        }
    }
    if cells.is_empty() {
        return Ok((chosen.0, Vec::new()));
    }
    let n_rows = cells.keys().map(|k| k.0).max().unwrap() + 1;
    let n_cols = cells.keys().map(|k| k.1).max().unwrap() + 1;
    let rows = (0..n_rows).map(|r| (0..n_cols).map(|c| cells.get(&(r, c)).cloned().unwrap_or_default()).collect()).collect();
    Ok((chosen.0, rows))
}
