//! 照合の道具（--compare-vba・--make-golden。Python 版 tools/compare_with_vba.py・make_golden.py を移したもの）。
//!
//! 受領ブックの正解データ（tests/fixtures/golden_202206.json）を、受領ブックと同じ形の .xlsm に書き戻して使う:
//! - make_golden: その .xlsm から作り直した正解データが、元の正解データと同じになる
//! - compare_vba: 旧 VBA と同じ判定方式で修正シート・月集計が全件一致し、修正版で変わるロットが 17 件
//! - 旧ツールの値を 1 つ変えると、その差を見つけて終了コード 1
mod common;

use std::collections::BTreeMap;
use std::io::Write;

use actuals::core::conditions::{FIELDS, LEGACY_COUNT};
use actuals::entry::{self, Cmd};
use common::{golden, Tmp};
use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value as J};

static DT: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2})$").unwrap());

fn col_name(mut c: usize) -> String {
    let mut s = String::new();
    while c > 0 {
        let r = (c - 1) % 26;
        s.insert(0, (b'A' + r as u8) as char);
        c = (c - 1) / 26;
    }
    s
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// 1 枚のシート（(行, 列) → 値）
#[derive(Default)]
struct Sheet(BTreeMap<(usize, usize), J>);

impl Sheet {
    fn set(&mut self, r: usize, c: usize, v: &J) {
        if !v.is_null() {
            self.0.insert((r, c), v.clone());
        }
    }
    fn xml(&self) -> String {
        let mut rows: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for ((r, c), v) in &self.0 {
            let at = format!("{}{r}", col_name(*c));
            let cell = match v {
                J::String(s) => match DT.captures(s) {
                    Some(m) => {
                        let n = |i: usize| m[i].parse::<i64>().unwrap();
                        let d = chrono::NaiveDate::from_ymd_opt(n(1) as i32, n(2) as u32, n(3) as u32).unwrap();
                        let days = (d - chrono::NaiveDate::from_ymd_opt(1899, 12, 30).unwrap()).num_days() as f64;
                        let serial = days + (n(4) * 3600 + n(5) * 60 + n(6)) as f64 / 86400.0;
                        format!(r#"<c r="{at}" s="1"><v>{serial}</v></c>"#)
                    }
                    None => format!(r#"<c r="{at}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#, esc(s)),
                },
                J::Bool(b) => format!(r#"<c r="{at}" t="b"><v>{}</v></c>"#, if *b { 1 } else { 0 }),
                J::Number(n) => format!(r#"<c r="{at}"><v>{n}</v></c>"#),
                other => panic!("{other}"),
            };
            rows.entry(*r).or_default().push(cell);
        }
        let body: String = rows.iter().map(|(r, cs)| format!(r#"<row r="{r}">{}</row>"#, cs.join(""))).collect();
        format!(r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{body}</sheetData></worksheet>"#)
    }
}

/// 正解データから、受領ブックと同じ形の .xlsm を作る
fn book_of(g: &J, path: &std::path::Path) {
    let mut data = Sheet::default();
    let header: Vec<String> = g["header"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect();
    for (i, h) in header.iter().enumerate() {
        data.set(1, i + 1, &json!(h));
    }
    for (ri, row) in g["rows"].as_array().unwrap().iter().enumerate() {
        for (i, h) in header.iter().enumerate() {
            data.set(ri + 2, i + 1, &row[h]);
        }
    }
    let mut fix = Sheet::default();
    fix.set(1, 1, &json!("訂正用"));
    let ov = g["overrides"].as_object().unwrap();
    for (r, e) in g["expected"]["fix"].as_object().unwrap() {
        let r: usize = r.parse().unwrap();
        for (c, k) in [(2, "auto"), (5, "year"), (6, "month"), (7, "day"), (8, "unit_w"), (9, "count"), (11, "lot"), (23, "choku")] {
            fix.set(r, c, &e[k]);
        }
        if let Some(v) = ov.get(e["lot"].as_str().unwrap()) {
            fix.set(r, 1, v);
        }
    }
    let mut set = Sheet::default();
    let cs = &g["conditions"];
    set.set(3, 5, &cs["basis_main"]);
    set.set(3, 15, &cs["basis_not"]);
    for (i, row) in cs["rows"].as_array().unwrap().iter().enumerate() {
        for (j, f) in FIELDS.iter().take(LEGACY_COUNT).enumerate() {
            set.set(5 + i, 3 + j, &row[f.0]);
        }
    }
    let m = &g["expected"]["month"];
    let mut month = Sheet::default();
    month.set(2, 2, &m["calendar"]);
    month.set(2, 4, &m["label"]);
    for d in 0..31 {
        month.set(3, d + 6, &m["day_weight"][d]);
        month.set(19, d + 6, &m["day_count"][d]);
    }
    for gi in 0..15 {
        month.set(gi + 4, 4, &m["names"][gi]);
        for d in 0..31 {
            month.set(gi + 4, d + 6, &m["weight"][gi][d]);
            month.set(gi + 20, d + 6, &m["count"][gi][d]);
        }
    }
    let gr = &g["expected"]["graph"];
    let mut graph = Sheet::default();
    graph.set(gr["selected_row"].as_u64().unwrap() as usize, 2, &json!("レ"));
    for (i, line) in gr["detail"].as_array().unwrap().iter().enumerate() {
        for (j, v) in line.as_array().unwrap().iter().enumerate() {
            graph.set(i + 3, j + 23, v);
        }
    }
    for i in 0..31 {
        for j in 0..6 {
            graph.set(i + 3, j + 10, &gr["shift"][i][j]);
        }
        graph.set(i + 3, 8, &gr["total"][i][0]);
        graph.set(i + 3, 9, &gr["total"][i][1]);
    }
    for (i, v) in gr["hits"].as_array().unwrap().iter().enumerate() {
        graph.set(i + 3, 5, v);
    }
    let names = ["DATA", "修正", "設定", "月集計", "ｸﾞﾗﾌ"];
    let sheets = [data, fix, set, month, graph];
    let wb = format!(r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>{}</sheets></workbook>"#,
                     names.iter().enumerate().map(|(i, n)| format!(r#"<sheet name="{n}" sheetId="{}" r:id="rId{}"/>"#, i + 1, i + 1)).collect::<String>());
    let rels = format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#,
                       (1..=names.len()).map(|i| format!(r#"<Relationship Id="rId{i}" Target="worksheets/sheet{i}.xml"/>"#)).collect::<String>());
    let mut z = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    let mut files = vec![
        ("[Content_Types].xml".to_string(), r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>"#.to_string()),
        ("xl/workbook.xml".into(), wb),
        ("xl/_rels/workbook.xml.rels".into(), rels),
        ("xl/styles.xml".into(), r#"<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="22"/></cellXfs></styleSheet>"#.into()),
    ];
    for (i, s) in sheets.iter().enumerate() {
        files.push((format!("xl/worksheets/sheet{}.xml", i + 1), s.xml()));
    }
    for (n, body) in files {
        z.start_file(n, o).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn make_golden_rebuilds_the_same_data() {
    let t = Tmp::new("golden");
    let g = golden();
    let book = t.0.join("受領ブック.xlsm");
    book_of(&g, &book);
    let out = t.0.join("out").join("golden.json");
    let line = actuals::tools::make_golden(&book, &out).unwrap();
    assert!(line.ends_with("rows=987 overrides=1 detail=210"), "{line}");
    let got: J = serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(got["source"], json!("受領ブック.xlsm"));
    for k in ["header", "rows", "overrides", "expected"] {
        assert_eq!(got[k], g[k], "{k}");
    }
    // 条件表: 旧ブックの 21 列と寸法の基準
    for k in ["basis_main", "basis_not"] {
        assert_eq!(got["conditions"][k], g["conditions"][k], "{k}");
    }
    for (a, b) in got["conditions"]["rows"].as_array().unwrap().iter().zip(g["conditions"]["rows"].as_array().unwrap()) {
        for f in FIELDS.iter().take(LEGACY_COUNT) {
            assert_eq!(a[f.0], b[f.0], "{}", f.0);
        }
    }
}

#[test]
fn compare_vba_finds_agreement_and_differences() {
    let t = Tmp::new("compare");
    let mut g = golden();
    let book = t.0.join("旧ツール.xlsm");
    book_of(&g, &book);
    let mut out = Vec::new();
    let rc = actuals::tools::compare_vba(&book, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(rc, 0, "{text}");
    assert!(text.contains("行: 987  手動訂正: 1  暦: genba  集計月: 2022/06"), "{text}");
    assert!(text.contains("[1] 修正シート（旧 VBA と同じ判定方式）: 全件一致"), "{text}");
    assert!(text.contains("[2] 月集計（2022/06）: 全セル一致"), "{text}");
    assert!(text.contains("[3] 修正版の判定方式で振り分けが変わるロット: 17 件"), "{text}");
    assert!(text.contains("未分類 → "), "{text}");

    // 旧ツールの値が違えば見つける
    g["expected"]["fix"]["2"]["count"] = json!(99);
    g["expected"]["month"]["weight"][0][0] = json!(1.5);
    let bad = t.0.join("違う.xlsm");
    book_of(&g, &bad);
    let mut out = Vec::new();
    let rc = actuals::tools::compare_vba(&bad, &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert_eq!(rc, 1, "{text}");
    assert!(text.contains("[1] 修正シート（旧 VBA と同じ判定方式）: 1 件の差"), "{text}");
    assert!(text.contains("H1445E0 枚数: Web版=3 旧ツール=99"), "{text}");
    assert!(text.contains("[2] 月集計（2022/06）: 1 セルの差"), "{text}");

    // exe のサブコマンドとして
    assert_eq!(entry::parse_args(&["--compare-vba".into(), "a.xlsm".into()]), Ok(Cmd::CompareVba { path: "a.xlsm".into() }));
    assert_eq!(entry::parse_args(&["--make-golden".into(), "a.xlsm".into(), "b.json".into()]),
               Ok(Cmd::MakeGolden { src: "a.xlsm".into(), dst: "b.json".into() }));
    assert!(entry::parse_args(&["--make-golden".into(), "a.xlsm".into()]).is_err());
    assert_eq!(entry::run(&Cmd::CompareVba { path: book.to_string_lossy().to_string() }, &[], false), 0);
    assert_eq!(entry::run(&Cmd::CompareVba { path: t.0.join("無い.xlsm").to_string_lossy().to_string() }, &[], false), 2);
}

/// 画面の自動確認（CI・試しに起動.bat）に使う見本のブック。ACTUALS_SAMPLE_BOOK に書き出す先を渡した時だけ作る
#[test]
fn sample_book_for_ui_check() {
    let Ok(dst) = std::env::var("ACTUALS_SAMPLE_BOOK") else { return };
    let dst = std::path::PathBuf::from(dst);
    if let Some(d) = dst.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    book_of(&golden(), &dst);
    assert!(dst.is_file());
}
