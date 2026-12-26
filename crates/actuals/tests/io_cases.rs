//! 取り込み（xls・貼り付け・.sqlite3・旧ブック）と CSV の書き出しを、Python 版の結果（tests/reference/io.json）と比べる。
//! 旧ブックは Python 版 tests/test_xlsm.py と同じ最小のブックを作って確かめる。
use std::io::Write;
use std::path::{Path, PathBuf};

use actuals::core::engine::Raw;
use actuals::core::value::Value;
use actuals::io::{export, source, xls, xlsm};
use chrono::NaiveDate;
use serde_json::{json, Value as J};

fn here(p: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(p)
}

fn reference() -> J {
    serde_json::from_str(&std::fs::read_to_string(here("tests/reference/io.json")).unwrap()).unwrap()
}

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let p = std::env::temp_dir().join(format!("actuals-io-{tag}-{n:x}"));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn rows_json(rows: &[Raw]) -> J {
    J::Array(rows.iter().map(|r| J::Object(r.iter().map(|(k, v)| (k.clone(), v.to_json())).collect())).collect())
}

fn assert_rows(got: &[Raw], want: &J, what: &str) {
    let g = rows_json(got);
    let w = want.as_array().unwrap();
    assert_eq!(got.len(), w.len(), "{what}: 行数");
    for (i, (a, b)) in g.as_array().unwrap().iter().zip(w).enumerate() {
        assert_eq!(a, b, "{what}: {i} 行目");
        // 列の並びも同じ
        let ka: Vec<&String> = a.as_object().unwrap().keys().collect();
        let kb: Vec<&String> = b.as_object().unwrap().keys().collect();
        assert_eq!(ka, kb, "{what}: {i} 行目の列の並び");
    }
}

#[test]
fn test_xls_reader_same_as_python() {
    let r = reference();
    let (name, lines) = xls::read_xls(&here("tests/fixtures/symnavi_page1.xls"), "Page1").unwrap();
    assert_eq!(name, r["xls"]["sheet"].as_str().unwrap());
    assert_eq!(serde_json::to_value(&lines).unwrap(), r["xls"]["rows"]);
    assert!(xls::is_xls(&here("tests/fixtures/symnavi_page1.xls")));
    assert!(!xls::is_xls(&here("tests/fixtures/golden_202206.json")));
}

#[test]
fn test_xls_date_and_number_text() {
    let r = reference();
    for p in r["excel_date"].as_array().unwrap() {
        assert_eq!(xls::excel_date(p[0].as_f64().unwrap()), p[1].as_str().unwrap(), "{}", p[0]);
    }
    for p in r["num_text"].as_array().unwrap() {
        assert_eq!(xls::num_text(p[0].as_f64().unwrap()), p[1].as_str().unwrap(), "{}", p[0]);
    }
}

#[test]
fn test_xls_bytes_import() {
    let r = reference();
    let t = Tmp::new("xls");
    let data = std::fs::read(here("tests/fixtures/symnavi_page1.xls")).unwrap();
    let (h, rows) = source::read_xls_bytes(&data, &t.0.join("up")).unwrap();
    assert_eq!(json!(h), r["xls_bytes"]["header"]);
    assert_rows(&rows, &r["xls_bytes"]["rows"], "xls");
    assert!(!t.0.join("up").join("upload.xls").exists());
    let e = source::read_xls_bytes(b"not an xls", &t.0.join("up")).unwrap_err();
    assert_eq!(e.type_name(), "SourceError");
    assert!(e.message.starts_with("xls を読めません: "));
}

#[test]
fn test_paste_same_as_python() {
    let r = reference();
    let (_, lines) = xls::read_xls(&here("tests/fixtures/symnavi_page1.xls"), "Page1").unwrap();
    let tsv: Vec<String> = lines.iter().take(120).map(|l| l.join("\t")).collect();
    let (h, rows) = source::parse_pasted(&tsv.join("\n")).unwrap();
    assert_eq!(json!(h), r["paste_xls"]["header"]);
    assert_rows(&rows, &r["paste_xls"]["rows"], "xls を貼った表");
    let paste = "\u{feff}ﾛｯﾄ番号\t実績_倉入重量\t備考\t\nL001\t1,234\t\"改行\nを含む\"\t\n\t\t\t\nL002\t0012\t\"引用\"\"符\"後ろ\t余り\textra\r\nL003\r\n  \t \n";
    let (h, rows) = source::parse_pasted(paste).unwrap();
    assert_eq!(json!(h), r["paste"]["header"]);
    assert_rows(&rows, &r["paste"]["rows"], "貼り付け");
    assert_eq!(source::parse_pasted(" \n\t\n").unwrap_err().message, "貼り付けた内容が空です。");
}

#[test]
fn test_sqlite_source_same_as_python() {
    let r = reference();
    let g: J = serde_json::from_str(&std::fs::read_to_string(here("tests/fixtures/golden_202206.json")).unwrap()).unwrap();
    let t = Tmp::new("sq");
    // Python 版 tests/helpers.write_source と同じ作り（列ごとに、1 つでも文字があれば全部を文字に）
    let header: Vec<String> = g["header"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect();
    let rows: Vec<&J> = g["rows"].as_array().unwrap().iter().take(50).collect();
    let db = t.0.join("KURAIRE.sqlite3");
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let cols: Vec<String> = header.iter().map(|h| format!("\"{h}\"")).collect();
        conn.execute(&format!("CREATE TABLE \"倉入実績\" ({})", cols.join(", ")), []).unwrap();
        let text_cols: Vec<bool> = header.iter().map(|h| rows.iter().any(|r| !r[h].is_null() && !r[h].is_number())).collect();
        for r in &rows {
            let vals: Vec<rusqlite::types::Value> = header.iter().zip(&text_cols).map(|(h, tc)| {
                let v = &r[h];
                if v.is_null() {
                    rusqlite::types::Value::Text(String::new())
                } else if *tc {
                    rusqlite::types::Value::Text(match v {
                        J::String(s) => s.clone(),
                        J::Number(n) if n.as_f64().map(|f| f.fract() == 0.0).unwrap_or(false) => (n.as_f64().unwrap() as i64).to_string(),
                        other => other.to_string(),
                    })
                } else {
                    actuals::app::stores::sql_v(v)
                }
            }).collect();
            let qs = vec!["?"; header.len()].join(",");
            conn.execute(&format!("INSERT INTO \"倉入実績\" VALUES ({qs})"), rusqlite::params_from_iter(vals)).unwrap();
        }
        conn.execute_batch("CREATE TABLE _meta (key TEXT PRIMARY KEY, value TEXT);
            INSERT INTO _meta VALUES ('generated_at', '2026-01-01T00:00:00'), ('table', '倉入実績'), ('run_id', 'test');").unwrap();
    }
    let s = source::read_sqlite(&db, &t.0.join("cache"), "").unwrap();
    assert_eq!(json!(s.columns), r["sqlite"]["columns"]);
    assert_rows(&s.rows, &r["sqlite"]["rows"], "sqlite");
    assert_eq!(s.table, r["sqlite"]["table"].as_str().unwrap());
    assert_eq!(s.meta.get("run_id").map(|s| s.as_str()), Some("test"));
    let m = std::fs::metadata(&db).unwrap();
    assert_eq!(s.fingerprint, format!("{}-{}", m.len(), actuals::app::sharedfile::mtime_ns(&m)));
    // 表が無い・ファイルが無い
    let e = source::read_sqlite(&db, &t.0.join("cache"), "無い表").unwrap_err();
    assert_eq!(e.message, "取り込み元に表「無い表」がありません。ある表: 倉入実績");
    let e = source::read_sqlite(&t.0.join("nothing.sqlite3"), &t.0.join("cache"), "").unwrap_err();
    assert!(e.message.starts_with("取り込み元のファイルがありません: "));
    std::fs::write(t.0.join("broken.sqlite3"), "これは SQLite ではありません").unwrap();
    let e = source::read_sqlite(&t.0.join("broken.sqlite3"), &t.0.join("cache"), "").unwrap_err();
    assert!(e.message.starts_with("取り込み元を読めません（壊れているか SQLite ではありません）: "), "{}", e.message);
}

#[test]
fn test_csv_same_as_python() {
    let r = reference();
    let t = Tmp::new("csv");
    let rows: Vec<Vec<J>> = r["csv"]["rows"].as_array().unwrap().iter().map(|x| x.as_array().unwrap().clone()).collect();
    let p = export::write_csv(&t.0, "月集計 2022/06", &["ロット".into(), "重量".into(), "VC".into()], &rows, "CSV").unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), r["csv"]["text"].as_str().unwrap());
    let name = p.file_name().unwrap().to_string_lossy().to_string();
    assert!(name.starts_with(&format!("{}_", r["csv"]["name"].as_str().unwrap())) && name.ends_with(".csv"), "{name}");
    let safe: Vec<String> = ["a/b:c", "  空白  の 名前 ", "__x__", "q\"<>|*?"].iter().map(|s| export::safe_name(s)).collect();
    assert_eq!(json!(safe), r["csv"]["safe"]);
    assert!(std::fs::read_dir(&t.0).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".tmp")));
}

// ---------------------------------------------------------------- 旧ブック（tests/test_xlsm.py）
const CT: &str = r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#;
const WB: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="DATA" sheetId="1" r:id="rId1"/><sheet name="修正" sheetId="2" r:id="rId2"/><sheet name="設定" sheetId="3" r:id="rId3"/></sheets></workbook>"#;
const RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Target="worksheets/sheet3.xml"/></Relationships>"#;
const STYLES: &str = r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="22"/></cellXfs></styleSheet>"#;

enum C {
    S(&'static str),
    N(f64),
    D(f64),
}

fn sheet(cells: &[(&str, C)]) -> String {
    let mut rows: std::collections::BTreeMap<u32, Vec<String>> = Default::default();
    for (r, v) in cells {
        let n: u32 = r.chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap();
        let c = match v {
            C::D(x) => format!(r#"<c r="{r}" s="1"><v>{x}</v></c>"#),
            C::S(s) => format!(r#"<c r="{r}" t="inlineStr"><is><t>{s}</t></is></c>"#),
            C::N(x) => format!(r#"<c r="{r}"><v>{x}</v></c>"#),
        };
        rows.entry(n).or_default().push(c);
    }
    let body: String = rows.iter().map(|(r, cs)| format!(r#"<row r="{r}">{}</row>"#, cs.join(""))).collect();
    format!(r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{body}</sheetData></worksheet>"#)
}

#[test]
fn test_old_workbook_read() {
    let t = Tmp::new("xlsm");
    let path = t.0.join("old.xlsm");
    let data = [("A1", C::S("ﾛｯﾄ番号")), ("B1", C::S("VC")), ("C1", C::S("BOX実績_作業終了_日付")),
                ("A2", C::S("L001")), ("B2", C::N(1.0)), ("C2", C::D(44713.65)), ("A3", C::S("L002")), ("B3", C::N(0.0)), ("C3", C::D(44714.0))];
    let fix = [("A1", C::S("訂正用")), ("K1", C::S("ﾛｯﾄ番号")), ("A3", C::N(7.0)), ("K2", C::S("L001")), ("K3", C::S("L002"))];
    let cond = [("E3", C::S("ｵｰﾀﾞｰ")), ("O3", C::S("製造")), ("C5", C::S("丸徳ﾗｲﾝ")), ("E5", C::S("*")), ("F5", C::N(0.1)), ("N5", C::S("*")), ("C6", C::S("L-1"))];
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        for (n, body) in [("[Content_Types].xml", CT.to_string()), ("xl/workbook.xml", WB.into()), ("xl/_rels/workbook.xml.rels", RELS.into()),
                          ("xl/styles.xml", STYLES.into()), ("xl/worksheets/sheet1.xml", sheet(&data)),
                          ("xl/worksheets/sheet2.xml", sheet(&fix)), ("xl/worksheets/sheet3.xml", sheet(&cond))] {
            z.start_file(n, o).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }
    let wb = xlsm::Workbook::open(&path).unwrap();
    let (header, rows) = xlsm::read_data_rows(&wb, "DATA").unwrap();
    assert_eq!(header, vec!["ﾛｯﾄ番号", "VC", "BOX実績_作業終了_日付"]);
    assert_eq!(rows[0]["BOX実績_作業終了_日付"], Value::Date(NaiveDate::from_ymd_opt(2022, 6, 1).unwrap().and_hms_opt(15, 36, 0).unwrap()));
    assert_eq!(rows[1]["VC"], Value::Int(0));
    let ov = xlsm::read_overrides(&wb, "修正").unwrap();
    assert_eq!(ov.len(), 1);
    assert_eq!(ov["L002"], Value::Int(7));
    let cs = xlsm::read_conditions(&wb, "設定").unwrap();
    assert_eq!((cs.basis_main.as_str(), cs.basis_not.as_str()), ("ｵｰﾀﾞｰ", "製造"));
    assert_eq!(cs.rows[0].name(), "丸徳ﾗｲﾝ");
    assert_eq!(cs.rows[0].get("t_min"), &Value::Float(0.1));
    assert_eq!(cs.rows[1].name(), "L-1");
    assert_eq!(cs.rows.len(), 15);
}
