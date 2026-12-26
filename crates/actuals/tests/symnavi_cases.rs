//! SymNavi 連携（データ更新の取り出し）を Python 版と比べる（tests/reference/symnavi.json。移行前の Python 版 tools/dump_reference.py の symnavi_cases が作った）。
//!
//! SymNavi の画面の代わりに FakeDde（Python 版の FakeDde と同じ動き）を使い、窓の見張り・VBScript・拡張 API は
//! 使えないものとして動かす（どの OS でも同じ正解）。DDE の命令の並び・エラーの文言・残ったファイルまで比べる。
mod common;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use actuals::app::credentials::Cred;
use actuals::app::runner::Report;
use actuals::app::symnavi::dde::{self, Dde, DdeError};
use actuals::app::symnavi::{self as sn, tsv, Dialog, ExtractOptions};
use actuals::core::value::Value;
use common::*;
use serde_json::{json, Map, Value as J};

fn reference() -> J {
    serde_json::from_str(&std::fs::read_to_string(here("tests/reference/symnavi.json")).unwrap()).unwrap()
}

fn sjis(s: &str) -> Vec<u8> {
    encoding_rs::SHIFT_JIS.encode(s).0.into_owned()
}

/// Python 版 symnavi_files と同じ中身
fn files() -> Arc<Map<String, J>> {
    let mut m = Map::new();
    let put = |m: &mut Map<String, J>, k: &str, b: Vec<u8>| {
        m.insert(k.into(), J::Array(b.into_iter().map(|x| json!(x)).collect()));
    };
    put(&mut m, "xls", std::fs::read(here("tests/fixtures/symnavi_page1.xls")).unwrap());
    put(&mut m, "txt", sjis("倉入実績（表題）\r\nﾛｯﾄ番号\t品名\t重量\r\nA001\tＳＵＳ板\t1,234.50\r\nA002\t鋼板\t35.000\r\n\r\n合計 2 件\r\n"));
    put(&mut m, "dup", sjis("ﾛｯﾄ番号\tBOX番号\tBox番号\t\tﾛｯﾄ番号\r\nB1\tx\ty\tz\tw\r\nB2\r\n"));
    put(&mut m, "empty", vec![]);
    Arc::new(m)
}

fn bytes(v: &J) -> Vec<u8> {
    v.as_array().unwrap().iter().map(|x| x.as_u64().unwrap() as u8).collect()
}

/// Python 版 FakeDde と同じ動き
struct FakeDde {
    plan: J,
    log: Arc<Mutex<Vec<String>>>,
    files: Arc<Map<String, J>>,
    cf: i64,
    opens: VecDeque<String>,
    err: u32,
}

fn err_of(name: &str) -> u32 {
    match name {
        "NOTPROCESSED" => 0x4009,
        "BUSY" => 0x4001,
        "NO_CONV" => 0x400A,
        "EXECACKTIMEOUT" => 0x4005,
        _ => panic!("{name}"),
    }
}

impl Dde for FakeDde {
    fn last_error(&self) -> u32 {
        self.err
    }
    fn connect(&mut self, service: &str, topic: &str) -> bool {
        self.log.lock().unwrap().push(format!("connect {service}/{topic}"));
        if self.cf > 0 {
            self.cf -= 1;
            self.err = err_of("NO_CONV");
            return false;
        }
        self.err = 0;
        true
    }
    fn execute(&mut self, command: &str, _timeout_ms: u32) -> (bool, u32, u32) {
        self.log.lock().unwrap().push(command.to_string());
        let ps = |k: &str| self.plan.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        if command.starts_with("[Open(") {
            let r = self.opens.pop_front().or_else(|| ps("open_rest")).unwrap_or_else(|| "ok".into());
            if r != "ok" {
                self.err = err_of(&r);
                return (false, 0, self.err);
            }
            return (true, 0x8000, 0);
        }
        if let Some(rest) = command.strip_prefix("[Save(\"") {
            let path = rest.split('"').next().unwrap();
            let mode = ps("save").unwrap_or_else(|| "ok".into());
            let write = ps("write").unwrap_or_else(|| "xls".into());
            if (mode == "ok" || mode == "timeout") && write != "none" {
                std::fs::write(path, bytes(&self.files[&write])).unwrap();
            }
            if mode == "ok" {
                return (true, 0x8000, 0);
            }
            self.err = err_of(if mode == "timeout" { "EXECACKTIMEOUT" } else { "NOTPROCESSED" });
            return (false, 0, self.err);
        }
        (true, 0x8000, 0)
    }
    fn pump(&mut self, seconds: f64) {
        dde::sleep(seconds);
    }
    fn close(&mut self) {
        self.log.lock().unwrap().push("close".into());
    }
}

fn norm(v: &J, tmp: &str) -> J {
    match v {
        J::Object(m) => J::Object(m.iter().map(|(k, x)| (k.clone(), norm(x, tmp))).collect()),
        J::Array(a) => J::Array(a.iter().map(|x| norm(x, tmp)).collect()),
        J::String(s) => {
            let mut s = s.replace(tmp, "<TMP>").replace('\\', "/");
            for (who, tag) in [(actuals::app::sharedfile::who_pc(), "<PC>"), (actuals::app::sharedfile::who_user(), "<USER>")] {
                if !who.is_empty() {
                    s = s.replace(&who, tag);
                }
            }
            J::String(s)
        }
        o => o.clone(),
    }
}

fn row_json(r: &indexmap::IndexMap<String, Value>) -> J {
    J::Object(r.iter().map(|(k, v)| (k.clone(), match v { Value::Text(s) => json!(s), o => panic!("{o:?}") })).collect())
}

/// 時間で回数が変わる送り直し（0.5 秒おき）は、続く同じ命令を 1 つにまとめて比べる
fn collapse(v: &J) -> Vec<String> {
    let mut o: Vec<String> = vec![];
    for x in v.as_array().unwrap() {
        let s = x.as_str().unwrap().to_string();
        if o.last() != Some(&s) {
            o.push(s);
        }
    }
    o
}

fn s(v: &J) -> String {
    v.as_str().unwrap().to_string()
}

#[test]
fn pure_functions_same_as_python() {
    let r = reference();
    for p in r["norm_number"].as_array().unwrap() {
        assert_eq!(tsv::norm_number(&s(&p[0])), s(&p[1]), "norm_number({})", p[0]);
    }
    let cases = [vec!["a", "A", "a_2", "a"], vec!["BOX番号", "Box番号", "box番号_2"], vec!["x", "y"], vec!["Straße", "STRASSE"]];
    for (c, want) in cases.iter().zip(r["unique_columns"].as_array().unwrap()) {
        let got = tsv::unique_columns(&c.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        assert_eq!(json!(got), *want, "unique_columns {c:?}");
    }
    let tmp = Tmp::new("symnavi-pure");
    let t = tmp.0.to_string_lossy().to_string();
    let tsvs: Vec<(&str, Vec<u8>)> = vec![
        ("plain", "a\tb\tc\n1\t2\t3\n4\t5\n6\t7\t8\t9\n\n\n10\t\t\n".into()),
        ("bom_crlf", b"\xef\xbb\xbf\x20col\r\n\tx\r\n1\t2\r\n\r\n".to_vec()),
        ("quotes", "h1\t\"h2\"\n\"a\tb\"\tc\n".into()),
        ("cr", b"a\rb\r1\r".to_vec()),
        ("dup", "k\tK\t\n1\t2\t3\n".into()),
    ];
    for (name, b) in tsvs {
        let p = tmp.0.join(format!("{name}.tsv"));
        std::fs::write(&p, b).unwrap();
        let (c, rows) = tsv::read_tsv(&p).unwrap();
        assert_eq!(json!([c, rows]), r["read_tsv"][name], "read_tsv {name}");
    }
    let f = files();
    let texts: Vec<(&str, Vec<u8>, &str, &str)> = vec![
        ("titled", bytes(&f["txt"]), "TXT", "cp932"),
        ("dup", bytes(&f["dup"]), "TXT", "cp932"),
        ("csv", sjis("\"ﾛｯﾄ番号\",\"品名\"\r\n\"C1\",\"a,b\"\r\n\"C2\",\"改\n行\"\r\n"), "CSV", "cp932"),
        ("bom", b"\xef\xbb\xbfx\ty\n1\t2\n".to_vec(), "TXT", "cp932"),
        ("utf8", "x\ty\n漢\t字\n".into(), "TXT", "utf-8"),
        ("nul", b"\x00\x01PK".to_vec(), "TXT", "cp932"),
        ("blank", b" \t \r\n\r\n".to_vec(), "TXT", "cp932"),
        ("lines", "a\tb\x0bc\td\x1ce\tf\u{2028}g\th\r\ni\tj".into(), "TXT", "utf-8"),
        ("footer_only", "a\tb\n1\t2\nnote\nend\n".into(), "TXT", "utf-8"),
    ];
    for (name, b, fmt, enc) in texts {
        let (src, dst) = (tmp.0.join(format!("t_{name}.txt")), tmp.0.join(format!("t_{name}.tsv")));
        std::fs::write(&src, b).unwrap();
        let got = match tsv::text_to_tsv(&src, &dst, fmt, enc) {
            Ok((a, b)) => json!({"ret": [a, b], "out": std::fs::read_to_string(&dst).unwrap()}),
            Err(e) => json!({"error": e.message.replace(&t, "<TMP>").replace('\\', "/"), "code": e.code}),
        };
        assert_eq!(got, r["text_to_tsv"][name], "text_to_tsv {name}");
    }
    let dst = tmp.0.join("x.tsv");
    let (a, b, sh) = tsv::xls_to_tsv(&here("tests/fixtures/symnavi_page1.xls"), &dst, "Page1").unwrap();
    assert_eq!(json!({"ret": [a, b, sh], "out": std::fs::read_to_string(&dst).unwrap()}), r["xls_to_tsv"]);

    let jobs: Vec<(&str, J, &str)> = vec![
        ("ok", json!({"ok": true, "fields": 3, "records": 2, "cols": [{"what": "cp", "kind": 1, "name": "ﾛｯﾄ番号"}, {"what": "di", "kind": 3, "name": "x"},
                                                                    {"what": "di", "kind": "4", "name": "重量"}, {"what": "di", "kind": 4, "name": "品名"}]}),
         "A1\t1,234.500\t板\\r\\n厚\nA2\t0012\t\t\n"),
        ("crlf", json!({"ok": true, "fields": 2, "records": 2, "cols": [{"what": "cp", "kind": 1, "name": "a"}, {"what": "cp", "kind": 1, "name": "b"}]}), "1\t2\r\n3\t4\r\n"),
        ("not_ok", json!({"ok": false, "error": "ログインできません"}), ""),
        ("names", json!({"ok": true, "fields": 2, "cols": [{"what": "cp", "kind": 1, "name": "a"}]}), "1\t2\n"),
        ("blank_name", json!({"ok": true, "fields": 1, "cols": [{"what": "cp", "kind": 1, "name": ""}]}), "1\n"),
        ("count", json!({"ok": true, "fields": 1, "records": 3, "cols": [{"what": "cp", "kind": 1, "name": "a"}]}), "1\n2\n"),
        ("width", json!({"ok": true, "fields": 2, "records": 0, "cols": [{"what": "cp", "kind": 1, "name": "a"}, {"what": "di", "kind": 4, "name": "b"}]}), "1\t2\n3\n"),
    ];
    for (name, job, text) in jobs {
        let p = tmp.0.join(format!("api_{name}.txt"));
        std::fs::write(&p, text).unwrap();
        let mut job = job.as_object().unwrap().clone();
        job.insert("out".into(), json!(p.to_string_lossy()));
        let job = J::Object(job);
        let d = tmp.0.join(format!("api_{name}.tsv"));
        let got = match tsv::build_tsv(&job, &d) {
            Ok((a, b)) => json!({"ret": [a, b], "out": std::fs::read_to_string(&d).unwrap(), "header": tsv::header_of(&job)}),
            Err(e) => json!({"error": e.0}),
        };
        assert_eq!(got, r["build_tsv"][name], "build_tsv {name}");
    }
    let waits: Vec<(i64, &str)> = vec![(3, ""), (35, ""), (40, "SymNavi のエラー:「x」"), (0, "")];
    for ((sec, text), want) in waits.into_iter().zip(r["wait_text"].as_array().unwrap()) {
        let d = Dialog { text: text.into(), error: String::new() };
        assert_eq!(sn::wait_text(sec, 120, &d, "SymNavi の結果を待っています"), s(want));
    }
    let kv = sn::kv("wait sec=5 limit=300 file=-1 own_books=0 x");
    assert_eq!(json!(kv), r["kv"]);
    assert_eq!(tsv::py_repr("a'b"), "\"a'b\"");
    assert_eq!(tsv::py_repr("表\t題\\"), "'表\\t題\\\\'");
}

/// Python 版 SYMNAVI_FLOWS と同じ並び
fn flows() -> Vec<(&'static str, J, J)> {
    vec![
        ("ok", json!({"connect_fail": 2, "open": ["NOTPROCESSED", "BUSY"], "save": "ok", "write": "xls"}), json!({})),
        ("text_in_xls_name", json!({"save": "ok", "write": "txt"}), json!({})),
        ("dup_columns", json!({"save": "timeout", "write": "dup"}), json!({})),
        ("no_file", json!({"save": "ok", "write": "none"}), json!({"result_wait_sec": 1})),
        ("empty_file", json!({"save": "ok", "write": "empty"}), json!({"result_wait_sec": 1})),
        ("no_connect", json!({"connect_fail": 99}), json!({"startup_wait_sec": 2})),
        ("open_refused", json!({"open_rest": "NOTPROCESSED"}), json!({"startup_wait_sec": 2})),
        ("save_refused", json!({"save": "notprocessed"}), json!({"startup_wait_sec": 1})),
        ("no_login", json!({}), json!({"cred": {"id": "", "pass": ""}})),
        ("no_rne", json!({}), json!({"rne": "none.RNE"})),
    ]
}

fn run_flow(tmp: &Path, name: &str, plan: &J, opt: &J, files: Arc<Map<String, J>>) -> (J, Vec<(Option<f64>, String)>) {
    let work = tmp.join(format!("flow_{name}"));
    std::fs::create_dir_all(&work).unwrap();
    let rne = work.join("梱包実績(当月_倉入れ日付順).RNE");
    std::fs::write(&rne, b"RNE").unwrap();
    let log = Arc::new(Mutex::new(vec![]));
    let cred = opt.get("cred").cloned().unwrap_or(json!({"id": "user1", "pass": "secret-pass"}));
    let o = ExtractOptions {
        rne: opt.get("rne").map(|r| work.join(r.as_str().unwrap())).unwrap_or(rne.clone()),
        work: work.clone(),
        exe: work.join("SymNavi.exe").to_string_lossy().to_string(),
        server: "SRV".into(),
        cred: Cred { id: s(&cred["id"]), pass: s(&cred["pass"]) },
        startup_wait_sec: opt.get("startup_wait_sec").and_then(|v| v.as_i64()).unwrap_or(20),
        result_wait_sec: opt.get("result_wait_sec").and_then(|v| v.as_i64()).unwrap_or(120),
        cscript_path: String::new(),
    };
    let reports: Arc<Mutex<Vec<(Option<f64>, String)>>> = Arc::new(Mutex::new(vec![]));
    let r2 = reports.clone();
    let report: Report = Arc::new(move |f: Option<f64>, t: &str| r2.lock().unwrap().push((f, t.to_string())));
    let (plan2, log2) = (plan.clone(), log.clone());
    let got = sn::extract_rows_with(&o, report, move |ext| {
        ext.offline = true;
        ext.dde_factory = Some(Box::new(move || -> Result<Box<dyn Dde>, DdeError> {
            let opens = plan2.get("open").and_then(|v| v.as_array()).map(|a| a.iter().map(s).collect()).unwrap_or_default();
            Ok(Box::new(FakeDde { plan: plan2.clone(), log: log2.clone(), files: files.clone(), cf: plan2.get("connect_fail").and_then(|v| v.as_i64()).unwrap_or(0), opens, err: 0 }))
        }));
    });
    let mut res = match got {
        Ok((columns, rows)) => {
            let n = rows.len();
            json!({"columns": columns, "count": n, "head": rows.iter().take(3).map(row_json).collect::<Vec<_>>(),
                   "tail": rows[n.saturating_sub(2)..].iter().map(row_json).collect::<Vec<_>>()})
        }
        Err(e) => json!({"error": e.message, "type": e.type_name()}),
    };
    res["dde"] = json!(*log.lock().unwrap());
    let mut left: Vec<String> = std::fs::read_dir(&work).unwrap().flatten().filter(|e| e.path().is_file() && e.path() != rne)
        .map(|e| e.file_name().to_string_lossy().to_string()).collect();
    left.sort();
    res["left"] = json!(left);
    let reps = reports.lock().unwrap().clone();
    (norm(&res, &tmp.to_string_lossy()), reps)
}

#[test]
fn extract_flows_same_as_python() {
    let r = reference();
    let tmp = Tmp::new("symnavi-flow");
    let f = files();
    let timed = ["no_connect", "open_refused", "save_refused"];
    std::thread::scope(|sc| {
        let hs: Vec<_> = flows().into_iter().map(|(name, plan, opt)| {
            let (tmp, f) = (tmp.0.clone(), f.clone());
            (name, sc.spawn(move || run_flow(&tmp, name, &plan, &opt, f)))
        }).collect();
        for (name, h) in hs {
            let (got, reps) = h.join().unwrap();
            let want = &r["flows"][name];
            if timed.contains(&name) {
                assert_eq!(collapse(&got["dde"]), collapse(&want["dde"]), "{name}: DDE の命令");
                let (mut g, mut w) = (got.clone(), want.clone());
                g.as_object_mut().unwrap().remove("dde");
                w.as_object_mut().unwrap().remove("dde");
                assert_eq!(g, w, "{name}");
            } else {
                assert_eq!(&got, want, "{name}");
            }
            // パスワードは画面への知らせに出さない
            assert!(reps.iter().all(|(_, t)| !t.contains("secret-pass")), "{name}");
            if name == "ok" {
                let last = reps.last().unwrap();
                assert_eq!(last.0, Some(1.0));
                assert!(reps.iter().any(|(_, t)| t.contains("SymNavi のログインを待っています")));
                assert!(reps.iter().any(|(_, t)| t.starts_with("SymNavi の準備ができるのを待っています（開く命令を送り直し中")));
            }
        }
    });
}

#[test]
fn shown_command_masks_login() {
    let ext = sn::SymNaviExtractor::new(sn::Config::default(), Cred { id: "user1".into(), pass: "secret-pass".into() }, &PathBuf::from("."));
    let c = ext.shown_command();
    assert_eq!(c, "\"C:\\NAVICL\\bin\\SymNavi.exe\" -d -u\"<ID>\",\"****\",\"NlmFaNgyNavd\"");
    assert!(!c.contains("user1") && !c.contains("secret-pass"));
}

#[test]
fn retry_rules() {
    struct Seq(VecDeque<u32>, Vec<String>);
    impl Dde for Seq {
        fn last_error(&self) -> u32 { 0 }
        fn connect(&mut self, _: &str, _: &str) -> bool { true }
        fn execute(&mut self, c: &str, _: u32) -> (bool, u32, u32) {
            self.1.push(c.into());
            match self.0.pop_front() { Some(0) | None => (true, 0x8000, 0), Some(e) => (false, 0, e) }
        }
        fn pump(&mut self, s: f64) { dde::sleep(s) }
        fn close(&mut self) {}
    }
    // BUSY・NOTPROCESSED は送り直す。それ以外（時間切れ等）は送り直さない
    let mut a = Seq(VecDeque::from(vec![dde::BUSY, dde::NOTPROCESSED, 0]), vec![]);
    let mut seen = vec![];
    let mut on = |n: u32, _w: f64, why: &str| seen.push((n, why.to_string()));
    let (ok, _, _) = dde::execute_with_retry(&mut a, "[X]", 1000, 5.0, &|_| {}, "x", None, Some(&mut on));
    assert!(ok);
    assert_eq!(a.1.len(), 3);
    assert_eq!(seen.iter().map(|x| x.1.clone()).collect::<Vec<_>>(), vec!["BUSY", "NOTPROCESSED"]);
    let mut b = Seq(VecDeque::from(vec![dde::EXECACKTIMEOUT, 0]), vec![]);
    let (ok, _, err) = dde::execute_with_retry(&mut b, "[X]", 1000, 5.0, &|_| {}, "x", None, None);
    assert!(!ok && err == dde::EXECACKTIMEOUT && b.1.len() == 1);
    // cancel が真なら送り直さない
    let mut c = Seq(VecDeque::from(vec![dde::BUSY; 20]), vec![]);
    let (ok, _, _) = dde::execute_with_retry(&mut c, "[X]", 1000, 5.0, &|_| {}, "x", Some(&|| true), None);
    assert!(!ok && c.1.len() == 1);
}
