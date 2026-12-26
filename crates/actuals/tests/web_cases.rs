//! 画面の API（サーバーを実際に立てて呼ぶ）。Python 版 tests/test_web.py を移し、Host・トークン・静的ファイル・
//! 多重起動・放置で終わる判定・stop.bat の片付けを足したもの。
mod common;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use actuals::app::logsetup as L;
use actuals::app::settings::Paths;
use actuals::web::process;
use actuals::web::serve::{self, http_call, ServeOpts, Started};
use actuals::web::{handle, Req, WebApp};
use common::{golden, write_source, Tmp};
use serde_json::{json, Value as J};

static ONE: Mutex<()> = Mutex::new(());

/// 記録の口・環境変数を替える試験は 1 本ずつ
fn one() -> MutexGuard<'static, ()> {
    let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("ACTUALS_TOOL_CONFIG", "{DATA}/config");
    g
}

struct Server {
    tmp: Tmp,
    paths: Paths,
    app: Arc<WebApp>,
    url: String,
    thread: Option<std::thread::JoinHandle<i32>>,
}

impl Server {
    fn start(tag: &str, settings: J) -> Server {
        let tmp = Tmp::new(tag);
        let paths = Paths::new(tmp.0.join("home"));
        for d in [paths.config(), paths.runtime(), paths.logs()] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(paths.config().join("settings.json"), settings.to_string()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<Started>();
        let p2 = paths.clone();
        let thread = std::thread::spawn(move || serve::serve(&p2, ServeOpts { open_browser: false, port: Some(0), ready: Some(tx) }));
        let st = rx.recv_timeout(Duration::from_secs(20)).expect("画面が始まらない");
        Server { tmp, paths, app: st.app, url: st.url.trim_end_matches('/').to_string(), thread: Some(thread) }
    }

    fn call(&self, path: &str, data: Option<J>, token: bool) -> (u16, J) {
        self.call_raw(path, data.map(|d| d.to_string().into_bytes()), token, "application/json")
    }

    fn call_raw(&self, path: &str, body: Option<Vec<u8>>, token: bool, ctype: &str) -> (u16, J) {
        let mut h: Vec<(&str, &str)> = vec![];
        if token {
            h.push(("X-Tool-Token", &self.app.token));
        }
        let method = if body.is_some() { "POST" } else { "GET" };
        if body.is_some() {
            h.push(("Content-Type", ctype));
        }
        let (st, b) = http_call(&self.url, method, path, &h, body.as_deref().unwrap_or(b""), Duration::from_secs(60)).expect("応答なし");
        (st, serde_json::from_slice(&b).unwrap_or(J::Null))
    }

    fn stop(&mut self) {
        self.app.request_shutdown("test");
        if let Some(t) = self.thread.take() {
            assert_eq!(t.join().unwrap(), 0);
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.stop();
        }
    }
}

fn s(v: &J) -> String {
    L::py_str(v)
}

fn lot_of(g: &J, i: usize) -> String {
    s(&g["rows"][i]["ﾛｯﾄ番号"])
}

/// Python 版 test_web.py の 01〜13 を同じ順に（1 つのサーバーに続けて呼ぶ。前の結果を使う試験がある）
#[test]
fn web_api_same_as_python() {
    let _g = one();
    let g = golden();
    let mut sv = Server::start("web", json!({}));
    let share = sv.tmp.0.join("share");
    std::fs::write(sv.paths.config().join("settings.json"),
                   json!({"shared_dir": share.to_string_lossy(), "export_dir": sv.tmp.0.join("export").to_string_lossy()}).to_string()).unwrap();
    let header: Vec<String> = g["header"].as_array().unwrap().iter().map(s).collect();
    let rows: Vec<&J> = g["rows"].as_array().unwrap().iter().collect();
    let src = sv.tmp.0.join("KURAIRE.sqlite3");
    write_source(&src, &header, &rows, "KURAIRE");

    // 01 トークンが要る
    let (code, body) = sv.call("/api/state", None, false);
    assert_eq!((code, body["error"]["code"].clone()), (403, json!("token")));
    assert_eq!(body["reload"], json!(true));

    // 02 取り込みと月
    let (code, st) = sv.call("/api/state", None, true);
    assert_eq!(code, 200, "{st}");
    assert_eq!(st["history"]["lots"], json!(0));
    assert_eq!(st["instance"], json!(sv.app.instance));
    let (code, res) = sv.call("/api/import/sqlite", Some(json!({"path": src.to_string_lossy()})), true);
    assert_eq!((code, res["rows"].clone(), res["added"].clone()), (200, json!(987), json!(987)), "{res}");
    let (_, st) = sv.call("/api/state", None, true);
    assert_eq!((st["default"]["year"].clone(), st["default"]["month"].clone()), (json!(2022), json!(6))); // 旧 VBA の集計月と同じ
    let (_, again) = sv.call("/api/import/sqlite", Some(json!({"path": src.to_string_lossy()})), true);
    assert_eq!((again["added"].clone(), again["same"].clone()), (json!(0), json!(987))); // 同じロットは増えない
    let (code, body) = sv.call("/api/import/sqlite", Some(json!({"path": sv.tmp.0.join("none.sqlite3").to_string_lossy()})), true);
    assert_eq!((code, body["error"]["code"].clone()), (422, json!("rejected")), "{body}"); // Python 版も UserError

    // 03 判定方式を旧 VBA と同じにすると、月集計が受領ブックと一致する（手動訂正も移す）
    let (_, cond) = sv.call("/api/conditions", None, true);
    let mut c = cond["conditions"].clone();
    c["rows"] = g["conditions"]["rows"].clone();
    c["rule_not_material"] = json!("temper_val");
    c["rule_not_hit"] = json!("stop");
    let (code, body) = sv.call("/api/conditions", Some(c), true);
    assert_eq!(code, 200, "{body}");
    for (lot, grp) in g["overrides"].as_object().unwrap() {
        let (code, body) = sv.call("/api/override", Some(json!({"lot": lot, "grp": grp, "reason": "旧ブック", "seen": null})), true);
        assert_eq!(code, 200, "{body}");
    }
    let (_, v) = sv.call("/api/month?y=2022&m=6&cal=genba&sel=9", None, true);
    let exp = &g["expected"]["month"];
    for (gi, gr) in v["groups"].as_array().unwrap().iter().enumerate() {
        if gr["named"] == json!(true) {
            for d in 0..31 {
                assert!((gr["weight"][d].as_f64().unwrap() - exp["weight"][gi][d].as_f64().unwrap()).abs() < 5e-7);
                assert_eq!(gr["count"][d].as_f64(), exp["count"][gi][d].as_f64());
            }
        }
    }
    assert_eq!(v["detail"].as_array().unwrap().len(), g["expected"]["graph"]["detail"].as_array().unwrap().len());
    assert_eq!(v["unclassified"], json!(17));
    let (_, cond) = sv.call("/api/conditions", None, true); // 修正版に戻す（後の試験のため）
    let mut c = cond["conditions"].clone();
    c["rule_not_material"] = json!("material");
    c["rule_not_hit"] = json!("skip");
    assert_eq!(sv.call("/api/conditions", Some(c), true).0, 200);
    assert_eq!(sv.call("/api/month?y=2022&m=6&cal=genba&sel=all", None, true).1["unclassified"], json!(0));

    // 04 競合
    let (_, cond) = sv.call("/api/conditions", None, true);
    let c = cond["conditions"].clone();
    assert_eq!(sv.call("/api/conditions", Some(c.clone()), true).0, 200);
    let (code, body) = sv.call("/api/conditions", Some(c), true); // 古い版のまま 2 回目
    assert_eq!((code, body["error"]["code"].clone()), (409, json!("stale")));
    let lot = lot_of(&g, 5);
    assert_eq!(sv.call("/api/override", Some(json!({"lot": lot, "grp": 2, "seen": null})), true).0, 200);
    let (code, body) = sv.call("/api/override", Some(json!({"lot": lot, "grp": 3, "seen": null})), true);
    assert_eq!(code, 409);
    assert!(body.get("current").is_some(), "{body}");
    assert_eq!(sv.call("/api/override", Some(json!({"lot": lot, "grp": null, "seen": 2})), true).0, 200);
    assert_eq!(sv.call("/api/override", Some(json!({"lot": "NO-SUCH", "grp": 1, "seen": null})), true).0, 422);

    // 05 条件表の誤り
    let (_, cond) = sv.call("/api/conditions", None, true);
    let mut c = cond["conditions"].clone();
    c["rows"][0]["t_min"] = json!("abc");
    let (code, body) = sv.call("/api/conditions", Some(c), true);
    assert_eq!(code, 422);
    assert!(body["error"]["message"].as_str().unwrap().contains("1 行目"), "{body}");

    // 06 影響の確認・ロット・年・振り分け確認・セル
    let (_, cond) = sv.call("/api/conditions", None, true);
    let mut c = cond["conditions"].clone();
    c["rows"][8]["t_min"] = json!(30); // L-1 を 30mm 以上に
    let (code, pv) = sv.call("/api/conditions/preview", Some(json!({"conditions": c, "y": 2022, "m": 6, "cal": "genba"})), true);
    assert_eq!(code, 200, "{pv}");
    assert!(!pv["changes"].as_array().unwrap().is_empty());
    let lot0 = lot_of(&g, 0);
    let (code, d) = sv.call(&format!("/api/lot?lot={}&cal=genba", pct(&lot0)), None, true);
    assert_eq!((code, d["auto"].clone()), (200, json!(9)), "{d}");
    assert_eq!(d["trace"].as_array().unwrap().len(), 15); // 9 行目で決まり、VC 行での確定が無いので全行を見る
    let (code, y) = sv.call("/api/year?fy=2022&cal=genba", None, true);
    assert_eq!(code, 200);
    assert!(y["months"][2]["weight_total"].as_f64().unwrap() > 0.0); // 6 月
    assert_eq!(sv.call("/api/review?y=2022&m=6&cal=genba", None, true).0, 200);
    let (code, cell) = sv.call("/api/cell?y=2022&m=6&cal=genba&g=9&d=22", None, true);
    assert_eq!(code, 200);
    assert!(cell["count"].as_f64().unwrap() > 0.0);
    let (code, body) = sv.call("/api/month?y=x&m=6", None, true); // 数でない指定
    assert_eq!((code, body["error"]["message"].clone()), (422, json!("y の指定が不正です。")));
    let (code, body) = sv.call("/api/month?y=2022&m=6&sel=abc", None, true);
    assert_eq!((code, body["error"]["message"].clone()), (422, json!("グループの指定が不正です。")));
    let (code, f) = sv.call(&format!("/api/find?q={}", pct(&lot0[..lot0.len() - 1])), None, true);
    assert_eq!(code, 200);
    assert!(f["lots"].as_array().unwrap().contains(&json!(lot0)));

    // 07 書き出しと貼り付け
    let (code, r) = sv.call("/api/export", Some(json!({"kind": "month", "y": 2022, "m": 6, "cal": "genba"})), true);
    assert_eq!(code, 200, "{r}");
    let text = std::fs::read_to_string(r["path"].as_str().unwrap()).unwrap();
    assert!(text.starts_with('\u{feff}') && text.contains("丸徳ﾗｲﾝ"));
    let mut tsv = header.join("\t");
    for r in &rows[..3] {
        tsv.push('\n');
        tsv.push_str(&header.iter().map(|h| if r[h].is_null() { String::new() } else { s(&r[h]) }).collect::<Vec<_>>().join("\t"));
    }
    let (code, res) = sv.call("/api/import/paste", Some(json!({"text": tsv})), true);
    assert_eq!((code, res["rows"].clone()), (200, json!(3)), "{res}");
    assert_eq!(res["same"].as_i64().unwrap() + res["changed"].as_i64().unwrap(), 3);
    assert_eq!(sv.call("/api/import/paste", Some(json!({"text": "a\tb\n1\t2"})), true).0, 422);
    let xls = std::fs::read(common::here("tests/fixtures/symnavi_page1.xls")).unwrap();
    let (code, res) = sv.call_raw("/api/import/xls?name=Page1.xls", Some(xls), true, "application/octet-stream");
    assert_eq!(code, 200, "{res}");
    assert_eq!(sv.call_raw("/api/import/xls", Some(b"not xls".to_vec()), true, "application/octet-stream").0, 422);

    // 08 設定の版
    let (_, st) = sv.call("/api/settings", None, true);
    for k in ["values", "resolved", "credentials", "revision", "fields", "groups", "data_dir", "log_dir", "log", "files"] {
        assert!(st.get(k).is_some(), "{k}");
    }
    let (code, _) = sv.call("/api/settings", Some(json!({"values": {"auto_import": false}, "revision": st["revision"]})), true);
    assert_eq!(code, 200);
    let (code, _) = sv.call("/api/settings", Some(json!({"values": {"auto_import": true}, "revision": st["revision"]})), true);
    assert_eq!(code, 409);
    let (_, st) = sv.call("/api/settings", None, true);
    assert_eq!(sv.call("/api/settings", Some(json!({"values": {"auto_import": true}, "revision": st["revision"]})), true).0, 200);

    // 09 SymNavi の無い PC は止める
    let (code, body) = sv.call("/api/rne/run", Some(json!({})), true);
    assert_eq!(code, 422);
    assert!(body["error"]["message"].as_str().unwrap().contains("この PC には SymNavi が入っていないため、データ更新できません"), "{body}");
    let (code, rne) = sv.call("/api/rne", None, true);
    assert_eq!((code, rne["running"].clone()), (200, json!(false)));

    // 10 パスワードは返さない
    assert_eq!(sv.call("/api/credentials", Some(json!({"id": "", "password": "x"})), true).0, 422);
    let (code, r) = sv.call("/api/credentials", Some(json!({"id": "user1", "password": "secret-pass"})), true);
    assert_eq!((code, r["id"].clone(), r["has_password"].clone(), r["ready"].clone()), (200, json!("user1"), json!(true), json!(true)));
    let (_, st) = sv.call("/api/settings", None, true);
    assert!(!st.to_string().contains("secret-pass"));
    let (_, st) = sv.call("/api/state", None, true);
    assert!(!st.to_string().contains("secret-pass"));
    let (_, r) = sv.call("/api/credentials", Some(json!({"id": "user2", "password": ""})), true); // 空ならパスワードはそのまま
    assert_eq!(r["has_password"], json!(true));

    // 11 秒の欄に文字
    let (_, st) = sv.call("/api/settings", None, true);
    assert_eq!(sv.call("/api/settings", Some(json!({"values": {"result_wait_sec": "abc"}, "revision": st["revision"]})), true).0, 422);

    // 12 予期しないエラーの番号が記録と同じ（Python 版も int("abc") は ValueError で 500）
    let logs = sv.tmp.0.join("logs12");
    L::setup(&logs.to_string_lossy(), &sv.tmp.0.join("local12"), false, 90, "t");
    let (code, body) = sv.call("/api/override", Some(json!({"lot": lot, "grp": "abc", "seen": null})), true);
    L::flush(Duration::from_secs(5));
    L::detach();
    assert_eq!((code, body["error"]["code"].clone()), (500, json!("unexpected")), "{body}");
    let msg = body["error"]["message"].as_str().unwrap().to_string();
    assert!(msg.contains("ValueError: invalid literal for int() with base 10: 'abc'"), "{msg}");
    let r = regex::Regex::new(r"E \d{6}-\d{6}-[0-9a-f]{2}").unwrap();
    let rf = r.find(&msg).unwrap().as_str().to_string();
    let ev = events(&logs.join(L::TOOL_ID));
    let err: Vec<&J> = ev.iter().filter(|e| e["kind"] == json!("エラー")).collect();
    assert_eq!(err.iter().map(|e| e["ref"].clone()).collect::<Vec<_>>(), vec![json!(rf)]);
    assert_eq!(err[0]["process"], json!("手動訂正"));
    assert_eq!(err[0]["error_type"], json!("ValueError"));
    assert!(ev.iter().any(|e| e["kind"] == json!("操作") && e["action"] == json!("手動訂正")), "{ev:?}");

    // 13 ログの出力パスを画面から指定 → 保存するとすぐ、その下の actualsdashboard に書く
    let (_, st) = sv.call("/api/settings", None, true);
    assert_eq!(st["values"]["log_dir"], json!(""));
    let (code, body) = sv.call("/api/settings", Some(json!({"values": {"log_dir": "logs"}, "revision": st["revision"]})), true);
    assert_eq!(code, 422);
    assert!(body["error"]["message"].as_str().unwrap().contains("フルパス"), "{body}");
    let out = sv.tmp.0.join("共有").join("logs");
    let (code, _) = sv.call("/api/settings", Some(json!({"values": {"log_dir": out.to_string_lossy()}, "revision": st["revision"]})), true);
    assert_eq!(code, 200);
    let (_, s2) = sv.call("/api/settings", None, true);
    assert_eq!(s2["values"]["log_dir"], json!(out.to_string_lossy()));
    assert_eq!(s2["log"]["wanted"], json!(out.join("actualsdashboard").to_string_lossy()));
    sv.call("/api/export", Some(json!({"kind": "month", "y": 2022, "m": 6, "cal": "genba"})), true);
    L::flush(Duration::from_secs(5));
    let names: Vec<String> = std::fs::read_dir(out.join("actualsdashboard")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert!(names.iter().any(|n| n.starts_with("actualsdashboard_記録_")), "{names:?}");
    let evf = out.join("actualsdashboard").join(L::event_name(&L::pc_name(), chrono::Local::now().date_naive()));
    assert!(std::fs::read_to_string(evf).unwrap().contains("CSV の書き出し"));
    let (_, s3) = sv.call("/api/settings", None, true);
    assert_eq!(sv.call("/api/settings", Some(json!({"values": {"log_dir": ""}, "revision": s3["revision"]})), true).0, 200);
    let (_, s4) = sv.call("/api/settings", None, true);
    assert_eq!(s4["log"]["wanted"], json!(sv.paths.logs().join("actualsdashboard").to_string_lossy()));
    L::detach();

    // 終了: server.json・web.lock を片付けて終わる
    assert!(sv.paths.runtime().join("server.json").is_file());
    let (code, r) = sv.call("/api/shutdown", Some(json!({})), true);
    assert_eq!((code, r["stopping"].clone()), (200, json!(true)));
    assert_eq!(sv.thread.take().unwrap().join().unwrap(), 0);
    assert!(!sv.paths.runtime().join("server.json").exists());
    assert!(!sv.paths.runtime().join("web.lock").exists());
}

fn pct(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn events(dir: &std::path::Path) -> Vec<J> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap() {
        let p: PathBuf = e.unwrap().path();
        if p.extension().map(|x| x == "jsonl").unwrap_or(false) {
            for line in std::fs::read_to_string(&p).unwrap().lines() {
                out.push(serde_json::from_str(line).unwrap());
            }
        }
    }
    out
}

fn req(method: &str, path: &str, host: &str, headers: &[(&str, &str)], body: &[u8]) -> Req {
    let (p, q) = path.split_once('?').unwrap_or((path, ""));
    let mut h = vec![("Host".to_string(), host.to_string())];
    h.extend(headers.iter().map(|(k, v)| (k.to_string(), v.to_string())));
    Req { method: method.into(), path: p.into(), query: q.into(), headers: h, body: body.to_vec() }
}

/// Host の確認・画面のファイル・トークンの差し込み・デスクトップ版の宛先
#[test]
fn host_static_and_desktop() {
    let _g = one();
    let mut sv = Server::start("host", json!({}));
    let port = sv.app.port.load(std::sync::atomic::Ordering::Relaxed);
    let good = format!("127.0.0.1:{port}");
    // 別の名前で来たものは断る（DNS の付け替えで外のページから呼ばれないように）
    for path in ["/", "/api/health", "/api/state"] {
        let r = handle(&sv.app, req("GET", path, "evil.example:80", &[("X-Tool-Token", &sv.app.token)], b""));
        assert_eq!((r.status, String::from_utf8_lossy(&r.body).to_string()), (403, "forbidden host".to_string()), "{path}");
    }
    assert_eq!(handle(&sv.app, req("POST", "/api/bye", "app.localhost", &[], b"{}")).status, 403);
    // 画面: トークンなどを差し込み、CSP を付ける
    let r = handle(&sv.app, req("GET", "/", &good, &[], b""));
    assert_eq!(r.status, 200);
    let html = String::from_utf8(r.body.clone()).unwrap();
    assert!(html.contains(&format!("name=\"app-token\" content=\"{}\"", sv.app.token)));
    assert!(!html.contains("{{TOKEN}}") && !html.contains("{{VERSION}}") && !html.contains("{{NAME}}") && !html.contains("{{INSTANCE}}"));
    let hv = |r: &actuals::web::Resp, k: &str| r.headers.iter().find(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone()).unwrap_or_default();
    assert_eq!(hv(&r, "Content-Type"), "text/html; charset=utf-8");
    assert!(hv(&r, "Content-Security-Policy").contains("frame-ancestors 'none'"));
    assert!(!hv(&r, "Content-Security-Policy").contains("ipc:"));
    assert_eq!(hv(&r, "Cache-Control"), "no-store");
    let r = handle(&sv.app, req("GET", "/js/api.js", &good, &[], b""));
    assert_eq!((r.status, hv(&r, "Content-Type").as_str()), (200, "text/javascript; charset=utf-8"));
    let r = handle(&sv.app, req("GET", "/css/base.css", &good, &[], b""));
    assert_eq!((r.status, hv(&r, "Content-Type").as_str()), (200, "text/css; charset=utf-8"));
    for bad in ["/../Cargo.toml", "/js/../../x", "/nothing.js", "/js//api.js"] {
        assert_eq!(handle(&sv.app, req("GET", bad, &good, &[], b"")).status, 404, "{bad}");
    }
    // 知らない API・形の悪い送信
    let tok = [("X-Tool-Token", sv.app.token.as_str())];
    let r = handle(&sv.app, req("GET", "/api/nothing", &good, &tok, b""));
    assert_eq!((r.status, r.json_body()["error"]["code"].clone()), (404, json!("not_found")));
    let r = handle(&sv.app, req("POST", "/api/nothing", &good, &tok, b"{}"));
    assert_eq!(r.status, 404);
    let r = handle(&sv.app, req("POST", "/api/override", &good, &tok, b"[1]"));
    assert_eq!((r.status, r.json_body()["error"]["message"].clone()), (422, json!("送信内容の形が不正です。")));
    let r = handle(&sv.app, req("POST", "/api/override", &good, &tok, b"{bad"));
    assert_eq!(r.status, 422);
    // health はトークンなしで答える（stop.bat・2 つ目の起動が使う）
    let r = handle(&sv.app, req("GET", "/api/health", &good, &[], b""));
    let h = r.json_body();
    assert_eq!((h["app_id"].clone(), h["ready"].clone(), h["pid"].clone()), (json!("actuals-dashboard"), json!(true), json!(std::process::id())));
    // 2 つ目の起動: 動いている画面を開いて終わる（0）
    let rc = serve::serve(&sv.paths, ServeOpts { open_browser: false, port: Some(0), ready: None });
    assert_eq!(rc, 0);
    assert!(sv.paths.runtime().join("web.lock").is_file()); // 動いている方の印は残る
    sv.stop();

    // デスクトップ版: 窓の中の宛先だけ・CSP に ipc
    let d = WebApp::new(sv.paths.clone(), true);
    assert_eq!(handle(&d, req("GET", "/", &good, &[], b"")).status, 403);
    let r = handle(&d, req("GET", "/", "app.localhost", &[], b""));
    assert_eq!(r.status, 200);
    assert!(hv(&r, "Content-Security-Policy").contains(" ipc: http://ipc.localhost"));
    let r = handle(&d, req("GET", "/api/state", "app.localhost", &[("X-Tool-Token", &d.token)], b""));
    assert_eq!(r.status, 200);
}

/// 画面をすべて閉じたら 2 分後、問い合わせが無いまま 12 時間で終わる。スリープ中・データ更新中は数えない
#[test]
fn idle_rules() {
    let _g = one();
    let tmp = Tmp::new("idle");
    let app = WebApp::new(Paths::new(tmp.0.join("home")), false);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    app.seen("tab-1");
    assert_eq!(app.idle_check(t + 10.0), None);
    app.bye("tab-1");
    assert_eq!(app.idle_check(t + 60.0), None); // まだ 2 分たっていない
    assert_eq!(app.idle_check(t + 100.0), None);
    assert_eq!(app.idle_check(t + 130.0), Some("closed"));
    // 閉じた後に別の画面が来れば終わらない
    app.seen("tab-2");
    assert_eq!(app.idle_check(t + 135.0), None);
    // スリープから戻った（前の見回りから 90 秒より空いた）: 止まっていた間は数えない
    let app = WebApp::new(Paths::new(tmp.0.join("home")), false);
    app.seen("");
    assert_eq!(app.idle_check(t + 10.0), None);
    assert_eq!(app.idle_check(t + 50_000.0), None);
    assert_eq!(app.idle_check(t + 50_000.0 + 12.0 * 3600.0 - 60.0), None); // 15 秒ごとでないので、これもスリープ扱い
    let app = WebApp::new(Paths::new(tmp.0.join("home")), false);
    app.seen("");
    let mut n = t;
    let mut why = None;
    while why.is_none() && n < t + 13.0 * 3600.0 {
        n += 15.0;
        why = app.idle_check(n);
    }
    assert_eq!(why, Some("idle"));
    assert!(n - t > 12.0 * 3600.0 && n - t <= 12.0 * 3600.0 + 15.0);
    // 窓のタブの名前は 40 文字まで
    let app = WebApp::new(Paths::new(tmp.0.join("home")), false);
    let long = "あ".repeat(50);
    app.seen(&long);
    app.bye(&"あ".repeat(40));
    assert_eq!(app.idle_check(t + 1.0), None);
    assert_eq!(app.idle_check(t + 80.0), None);
    assert_eq!(app.idle_check(t + 160.0), Some("closed"));
}

/// web.lock: 動いている版の印・残った印の回収・番号の使い回し・デスクトップ版がいればブラウザ版は止まる・stop.bat の片付け
#[test]
fn lock_and_stop() {
    let _g = one();
    let tmp = Tmp::new("lock");
    let paths = Paths::new(tmp.0.join("home"));
    std::fs::create_dir_all(paths.runtime()).unwrap();
    let lockf = paths.runtime().join("web.lock");
    // 自分の記録は「動いている」
    let me = process::lock_record("browser");
    assert!(process::is_ours(&me));
    assert_eq!(me["pid"], json!(std::process::id()));
    assert!(me.get("started").is_some());
    // 起動時刻が違う（番号が使い回された）
    let mut other = me.clone();
    other.insert("started".into(), json!(me["started"].as_f64().unwrap_or(0.0) - 1000.0));
    assert!(!process::is_ours(&other));
    // 前の版の記録（起動時刻なし）: 書いた時刻より後に起動したプロセスは本人ではない
    let mut old = me.clone();
    old.remove("started");
    old.insert("time".into(), json!("2001-01-01T00:00:00"));
    assert!(!process::is_ours(&old));
    old.insert("time".into(), json!(chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()));
    assert!(process::is_ours(&old));
    // 終わったプロセス
    let mut gone = me.clone();
    gone.insert("pid".into(), json!(4_000_000));
    assert!(!process::is_ours(&gone));
    assert!(!process::is_ours(&serde_json::Map::new()));

    // 取り合い: 1 つだけ。死んだプロセスの印は回収する
    let mut a = process::LocalLock::new(lockf.clone(), "browser");
    a.acquire().unwrap();
    let mut b = process::LocalLock::new(lockf.clone(), "desktop");
    assert!(b.acquire().is_err());
    assert_eq!(process::other_running(&paths, "desktop").map(|r| r["mode"].clone()), Some(json!("browser")));
    assert!(process::other_running(&paths, "browser").is_none());
    a.release();
    std::fs::write(&lockf, json!({"mode": "browser", "pid": 4_000_000, "time": "2001-01-01T00:00:00", "started": 1.0}).to_string()).unwrap();
    b.acquire().unwrap();
    assert_eq!(process::read_json(&lockf)["mode"], json!("desktop"));
    assert_eq!(process::read_json(&lockf)["exe_pid"], json!(std::process::id()));
    // デスクトップ版が動いている → ブラウザ版は 5 で止まる
    std::env::set_var("ACTUALS_NO_DIALOG", "1");
    assert_eq!(serve::serve(&paths, ServeOpts { open_browser: false, port: Some(0), ready: None }), 5);
    b.release();
    assert!(!lockf.exists());

    // stop.bat: 動いていない（残った印だけ）→ 片付けて 0。番号が生きていても起動時刻が違えば終わらせない
    std::fs::write(&lockf, J::Object(other.clone()).to_string()).unwrap();
    std::fs::write(paths.runtime().join("server.json"), json!({"url": "http://127.0.0.1:9/"}).to_string()).unwrap();
    assert_eq!(serve::stop_running(&paths, 1.0), 0);
    assert!(!lockf.exists() && !paths.runtime().join("server.json").exists());
    assert_eq!(serve::stop_running(&paths, 1.0), 0); // 何も無い
}
