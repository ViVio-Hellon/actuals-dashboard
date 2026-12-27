//! 画面から呼ぶ処理の残り（Python 版 tests/test_conditions_export.py・test_move_local.py・test_condition_order.py の Screen を移したもの）
mod common;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use actuals::app::error::Kind;
use actuals::app::paths_check as P;
use actuals::app::service::Service;
use actuals::app::settings::{Paths, Settings};
use actuals::core::conditions::ConditionSet;
use actuals::core::engine::Raw;
use actuals::core::value::Value;
use common::{golden, Tmp};
use serde_json::{json, Value as J};

static ONE: Mutex<()> = Mutex::new(());

fn one() -> MutexGuard<'static, ()> {
    let g = ONE.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("ACTUALS_TOOL_CONFIG", "{DATA}/config"); // 設定の置き場所を各試験のデータの場所へ
    g
}

struct Home {
    tmp: Tmp,
    home: PathBuf,
}

impl Home {
    fn new(tag: &str) -> Home {
        let tmp = Tmp::new(tag);
        let home = tmp.0.join("home");
        std::fs::create_dir_all(home.join("config")).unwrap();
        Home { tmp, home }
    }
    fn settings(&self, d: J) {
        std::fs::write(self.home.join("config").join("settings.json"), d.to_string()).unwrap();
    }
    fn svc(&self) -> Service {
        Service::new(Paths::new(&self.home))
    }
}

/// tests の _rows（値はすべて文字。空は ""）
fn rows(g: &J, a: usize, b: usize) -> Vec<Raw> {
    g["rows"].as_array().unwrap()[a..b].iter().map(|r| {
        r.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Value::Text(if v.is_null() { String::new() } else { actuals::app::logsetup::py_str(v) }))).collect()
    }).collect()
}

fn header(g: &J) -> Vec<String> {
    g["header"].as_array().unwrap().iter().map(|h| h.as_str().unwrap().to_string()).collect()
}

fn lot(r: &Raw) -> String {
    r["ﾛｯﾄ番号"].py_str()
}

// ---------------------------------------------------------------- 条件表の出力先
fn read_export(out: &std::path::Path) -> (Vec<serde_json::Map<String, J>>, std::collections::HashMap<String, String>) {
    let con = rusqlite::Connection::open(out.join("actualsdashboard_条件表.sqlite3")).unwrap();
    let rows = actuals::app::stores::query_maps(&con, "SELECT * FROM \"条件表\" ORDER BY \"見る順番\"", []).unwrap();
    let mut st = con.prepare("SELECT \"項目\", \"値\" FROM \"情報\"").unwrap();
    let info = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).unwrap().map(|x| x.unwrap()).collect();
    (rows, info)
}

#[test]
fn conditions_export_contents() {
    let _g = one();
    let h = Home::new("cx1");
    let out = h.tmp.0.join("出力");
    h.settings(json!({"shared_dir": h.tmp.0.join("share").to_string_lossy(), "conditions_export_dir": out.to_string_lossy()}));
    let svc = h.svc();
    let r = svc.export_conditions().unwrap();
    assert_eq!(r["written"], json!(true), "{r}");
    let (rows, info) = read_export(&out);
    assert_eq!(r["rows"], json!(rows.len()));
    assert_eq!(rows.iter().map(|x| x["番号"].clone()).collect::<Vec<_>>(), (1..15).map(|n| json!(n)).collect::<Vec<_>>()); // 名前のある 14 グループ
    let lvc = rows.iter().find(|x| x["グループ名"] == json!("LVC")).unwrap();
    // 数は値で比べる（Python 版の assertEqual も 1.0 == 1。型そのものは service_cases.rs で Python 版の .sqlite3 と比べている）
    let f = |k: &str| lvc[k].as_f64();
    assert_eq!((f("VC優先"), f("板厚MIN"), f("板厚MAX"), f("単重MAX")), (Some(1.0), Some(1.0), Some(20.0), Some(265.0)));
    assert!(lvc["材質"].is_null()); // 条件なしは NULL
    assert_eq!((f("除外を使う"), f("除外_板厚MAX未満")), (Some(1.0), Some(1.5)));
    assert!(lvc["除外_製造材質"].as_str().unwrap().starts_with("-99*,3N*"));
    let toto = rows.iter().find(|x| x["グループ名"] == json!("ﾄｯﾄ")).unwrap();
    assert_eq!(toto["VC優先"].as_f64(), Some(0.0));
    assert!(toto["除外_板厚MIN"].is_null());
    assert!(info.contains_key("決まり方"));
    assert_eq!(info["寸法の基準"], "ｵｰﾀﾞｰ");
}

#[test]
fn conditions_written_on_every_save_in_check_order() {
    let _g = one();
    let h = Home::new("cx2");
    let out = h.tmp.0.join("出力");
    h.settings(json!({"shared_dir": h.tmp.0.join("share").to_string_lossy(), "conditions_export_dir": out.to_string_lossy()}));
    let svc = h.svc();
    let mut d = svc.conditions(0, 0, "genba").unwrap()["conditions"].clone();
    d["order"] = json!(std::iter::once(12).chain((1..16).filter(|n| *n != 12)).collect::<Vec<_>>());
    let o = svc.save_conditions(&d).unwrap();
    assert_eq!(o["exported"]["written"], json!(true), "{o}");
    let (rows, info) = read_export(&out);
    assert_eq!((rows[0]["見る順番"].clone(), rows[0]["番号"].clone(), rows[0]["グループ名"].clone()), (json!(1), json!(12), json!("LVC")));
    assert_eq!(info["版"], svc.master().conditions().unwrap().rev.to_string());
}

#[test]
fn conditions_not_set_means_not_written() {
    let _g = one();
    let h = Home::new("cx3");
    let out = h.tmp.0.join("出力");
    h.settings(json!({"shared_dir": h.tmp.0.join("share").to_string_lossy()}));
    let svc = h.svc();
    let r = svc.export_conditions().unwrap();
    assert_eq!(r["written"], json!(false));
    assert!(r["message"].as_str().unwrap().contains("未設定"));
    let d = svc.conditions(0, 0, "genba").unwrap()["conditions"].clone();
    assert_eq!(svc.save_conditions(&d).unwrap()["exported"]["written"], json!(false)); // 保存は通る
    assert!(!out.exists());
}

#[test]
fn conditions_export_setting_and_check() {
    let _g = one();
    let h = Home::new("cx4");
    let out = h.tmp.0.join("出力");
    h.settings(json!({"shared_dir": h.tmp.0.join("share").to_string_lossy(), "conditions_export_dir": out.to_string_lossy()}));
    let s = Settings::new(&Paths::new(&h.home));
    assert_eq!(s.load()["conditions_export_dir"], json!(out.to_string_lossy()));
    assert_eq!(P::check_all(&serde_json::Map::new(), &Paths::new(&h.home))["conditions_export_dir"]["state"], json!("ok"));
    let mut v = serde_json::Map::new();
    v.insert("conditions_export_dir".into(), json!(out.to_string_lossy()));
    assert_eq!(P::check_all(&v, &Paths::new(&h.home))["conditions_export_dir"]["state"], json!("ok"));
}

// ---------------------------------------------------------------- この PC に貯めた分を共有へ移す
/// ② が空欄のまま、この PC に 30 ロット・手動訂正 1 件・条件表の変更を貯める
fn local(h: &Home, g: &J) -> (Service, String) {
    h.settings(json!({}));
    let svc = h.svc();
    svc.import_rows(&header(g), &rows(g, 0, 30), "paste", "試験").unwrap();
    let lot_a = lot(&rows(g, 0, 1)[0]);
    svc.set_override(&lot_a, Some(3), "この PC で直した", None).unwrap();
    let mut cs = svc.master().conditions().unwrap();
    cs.rows[1].set("name", Value::Text("この PC で付けた名前".into()));
    let rev = cs.rev;
    svc.master().save_conditions(&cs, rev, "").unwrap();
    assert!(svc.local_leftover().unwrap().is_null()); // ② が空欄の間は、この PC が置き場所そのもの
    (svc, lot_a)
}

#[test]
fn move_merges_without_overwriting() {
    let _g = one();
    let g = golden();
    let h = Home::new("mv1");
    let share = h.tmp.0.join("共有");
    let (_, lot_a) = local(&h, &g);
    // 共有には別の PC が先に 20〜40 行目を入れ、25 行目の手動訂正も付けている
    h.settings(json!({"shared_dir": share.to_string_lossy()}));
    let other = h.svc();
    other.import_rows(&header(&g), &rows(&g, 20, 40), "paste", "別の PC").unwrap();
    let lot_b = lot(&rows(&g, 25, 26)[0]);
    other.set_override(&lot_b, Some(6), "共有で直した", None).unwrap();
    let before = other.history().lot(&lot_b).unwrap().unwrap().data_json;

    let svc = h.svc();
    let lf = svc.local_leftover().unwrap();
    assert_eq!((lf["lots"].clone(), lf["new_lots"].clone(), lf["overrides"].clone(), lf["conditions"].clone()), (json!(30), json!(20), json!(1), json!(true)));
    let r = svc.move_local_to_shared().unwrap();
    assert_eq!((r["lots"]["added"].clone(), r["lots"]["kept"].clone()), (json!(20), json!(10)), "{r}");
    assert_eq!((r["overrides_added"].clone(), r["overrides_kept"].clone()), (json!(1), json!(0)));
    assert_eq!(r["conditions"], json!("copied")); // 共有はまだ初期値だった
    assert_eq!(svc.history().summary().unwrap()["lots"], json!(40));
    assert_eq!(svc.history().lot(&lot_b).unwrap().unwrap().data_json, before); // 共有にあったロットは共有のまま
    let ov = svc.master().overrides().unwrap();
    assert_eq!(actuals::app::stores::override_grp(&ov[&lot_a]), Some(3));
    assert_eq!(ov[&lot_a]["reason"], json!("この PC で直した"));
    assert_eq!(actuals::app::stores::override_grp(&ov[&lot_b]), Some(6));
    assert_eq!(svc.master().conditions().unwrap().rows[1].name(), "この PC で付けた名前");
    assert_eq!(svc.history().summary().unwrap()["last"]["kind"], json!("move"));
    // この PC の物は名前を変えて残す。もう一度は出ない・二重に入らない
    let names: Vec<String> = std::fs::read_dir(h.home.join("shared")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.ends_with(".sqlite3")).collect();
    assert!(names.iter().any(|n| n.contains("_移した_")), "{names:?}");
    assert!(!names.contains(&"actuals_history.sqlite3".to_string()));
    assert!(svc.local_leftover().unwrap().is_null());
    assert_eq!(svc.move_local_to_shared().unwrap_err().kind, Kind::UserError);
}

#[test]
fn move_keeps_shared_conditions_already_saved() {
    let _g = one();
    let g = golden();
    let h = Home::new("mv2");
    let share = h.tmp.0.join("共有");
    local(&h, &g);
    h.settings(json!({"shared_dir": share.to_string_lossy()}));
    let other = h.svc();
    let mut cs = other.master().conditions().unwrap();
    cs.rows[2].set("name", Value::Text("共有で付けた名前".into()));
    let rev = cs.rev;
    other.master().save_conditions(&cs, rev, "").unwrap();
    let svc = h.svc();
    let r = svc.move_local_to_shared().unwrap();
    assert_eq!(r["conditions"], json!("kept"));
    let got = svc.master().conditions().unwrap();
    assert_eq!(got.rows[2].name(), "共有で付けた名前");
    assert_ne!(got.rows[1].name(), "この PC で付けた名前");
}

#[test]
fn move_switch_does_not_show_old_place() {
    // ② を変えた直後、共有にまだ何も無い時に、この PC の写しを共有の物として読まない
    let _g = one();
    let g = golden();
    let h = Home::new("mv3");
    let (svc, _) = local(&h, &g);
    assert_eq!(svc.history().summary().unwrap()["lots"], json!(30));
    h.settings(json!({"shared_dir": h.tmp.0.join("共有").to_string_lossy()}));
    assert_eq!(svc.history_summary().unwrap()["lots"], json!(0));
    assert_eq!(svc.local_leftover().unwrap()["new_lots"], json!(30));
}

#[test]
fn move_nothing_to_move() {
    let _g = one();
    let h = Home::new("mv4");
    h.settings(json!({"shared_dir": h.tmp.0.join("共有").to_string_lossy()}));
    assert!(h.svc().local_leftover().unwrap().is_null());
}

// ---------------------------------------------------------------- 条件表の見る順番（画面）
fn screen(tag: &str) -> (Home, Service, J) {
    let g = golden();
    let h = Home::new(tag);
    h.settings(json!({"shared_dir": h.tmp.0.join("share").to_string_lossy()}));
    let svc = h.svc();
    svc.import_rows(&header(&g), &rows(&g, 0, g["rows"].as_array().unwrap().len()), "paste", "t").unwrap();
    let old = svc.master().conditions().unwrap(); // 受領ブックの設定シートの条件で試す
    let mut d = old.to_json();
    d["rows"] = g["conditions"]["rows"].clone();
    svc.master().save_conditions(&ConditionSet::from_json(&d), old.rev, "").unwrap();
    (h, svc, g)
}

fn order_first(n: i64) -> J {
    json!(std::iter::once(n).chain((1..16).filter(|x| *x != n)).collect::<Vec<_>>())
}

#[test]
fn screen_counts_per_group() {
    let _g = one();
    let (_h, svc, _) = screen("sc1");
    let v = svc.conditions(2022, 6, "genba").unwrap();
    let c = v["counts"].as_object().unwrap();
    assert_eq!(c["9"]["count"], json!(211)); // L-1（受領ブックの件数と同じ）
    assert_eq!(c.values().map(|x| x["count"].as_i64().unwrap()).sum::<i64>(), 973); // 板形状の全件
    assert_eq!(v["conditions"]["order"], json!((1..16).collect::<Vec<_>>()));
}

#[test]
fn screen_preview_returns_counts_after() {
    let _g = one();
    let (_h, svc, _) = screen("sc2");
    let mut d = svc.conditions(0, 0, "genba").unwrap()["conditions"].clone();
    d["order"] = order_first(9);
    let r = svc.preview_conditions(&d, 2022, 6, "genba").unwrap();
    assert!(r["counts"]["9"]["count"].as_i64().unwrap() > 211);
    assert!(!r["changes"].as_array().unwrap().is_empty());
}

#[test]
fn screen_try_lot_with_draft() {
    let _g = one();
    let (_h, svc, g) = screen("sc3");
    let l = lot(&rows(&g, 0, 1)[0]);
    let mut d = svc.conditions(0, 0, "genba").unwrap()["conditions"].clone();
    let r = svc.try_lot(&d, &l, "genba").unwrap();
    assert_eq!(r["group"], r["now"]);
    assert!(!r["trace"].as_array().unwrap().is_empty());
    assert!(r["values"].get("板厚").is_some());
    d["order"] = order_first(9);
    let r2 = svc.try_lot(&d, &l, "genba").unwrap();
    assert_eq!(r2["trace"][0]["row"], json!(9));
    assert_eq!(svc.try_lot(&d, "NOPE", "genba").unwrap_err().kind, Kind::UserError);
}

#[test]
fn screen_order_is_saved() {
    let _g = one();
    let (_h, svc, _) = screen("sc4");
    let mut d = svc.conditions(0, 0, "genba").unwrap()["conditions"].clone();
    d["order"] = order_first(14);
    svc.save_conditions(&d).unwrap();
    assert_eq!(svc.master().conditions().unwrap().order[0], 14);
}

// ---------------------------------------------------------------- データ更新（Python 版 test_paths.py の DataUpdate）
fn update_home(tag: &str, cred: bool) -> (Home, PathBuf, PathBuf) {
    let h = Home::new(tag);
    let rne = h.tmp.0.join("梱包実績(当月_倉入れ日付順).RNE");
    std::fs::write(&rne, "x").unwrap();
    let exe = h.tmp.0.join("SymNavi.exe");
    std::fs::write(&exe, "x").unwrap();
    h.settings(json!({"shared_dir": h.tmp.0.join("share").to_string_lossy(), "rne_path": rne.to_string_lossy(),
                      "symnavi_exe": exe.to_string_lossy(), "work_dir": h.tmp.0.join("work").to_string_lossy()}));
    if cred {
        actuals::app::credentials::save(&Paths::new(&h.home), "u", "p").unwrap();
    }
    (h, rne, exe)
}

fn wait_done(svc: &Service) {
    for _ in 0..100 {
        if !svc.rne.status()["ok"].is_null() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[test]
fn update_extracts_and_imports() {
    let _g = one();
    let (h, rne, exe) = update_home("up1", true);
    let svc = std::sync::Arc::new(h.svc());
    let seen: std::sync::Arc<Mutex<Option<J>>> = Default::default();
    let (seen2, g) = (seen.clone(), golden());
    *svc.extract.lock().unwrap() = Some(std::sync::Arc::new(move |o: &actuals::app::symnavi::ExtractOptions, report: actuals::app::runner::Report| {
        *seen2.lock().unwrap() = Some(json!({"rne": o.rne, "exe": o.exe, "server": o.server, "cred": {"id": o.cred.id, "pass": o.cred.pass}}));
        report(Some(0.5), "SymNavi の結果を読み込んでいます");
        Ok((header(&g), rows(&g, 0, 50)))
    }));
    svc.run_update().unwrap();
    wait_done(&svc);
    let st = svc.rne.status();
    assert_eq!(st["ok"], json!(true), "{}", st["message"]);
    assert_eq!(seen.lock().unwrap().clone().unwrap(),
               json!({"rne": rne, "exe": exe.to_string_lossy(), "server": "NlmFaNgyNavd", "cred": {"id": "u", "pass": "p"}}));
    let sum = svc.history().summary().unwrap();
    assert_eq!(sum["lots"], json!(50));
    assert_eq!(sum["last"]["kind"], json!("symnavi"));
    assert_eq!(st["progress"], json!(100));
}

#[test]
fn update_failure_is_reported() {
    let _g = one();
    let (h, _, _) = update_home("up2", true);
    let svc = std::sync::Arc::new(h.svc());
    *svc.extract.lock().unwrap() = Some(std::sync::Arc::new(|_: &actuals::app::symnavi::ExtractOptions, _: actuals::app::runner::Report| {
        Err(actuals::app::error::AppError::internal("RuntimeError", "SymNavi の結果が届きません（時間切れ）"))
    }));
    svc.run_update().unwrap();
    wait_done(&svc);
    let st = svc.rne.status();
    assert_eq!(st["ok"], json!(false));
    assert!(st["message"].as_str().unwrap().contains("時間切れ"), "{}", st["message"]);
    assert_eq!(svc.history().summary().unwrap()["lots"], json!(0));
}

#[test]
fn update_refuses_without_settings() {
    let _g = one();
    let (h, rne, _) = update_home("up3", false);
    std::fs::remove_file(&rne).unwrap();
    let svc = std::sync::Arc::new(h.svc());
    let e = svc.run_update().unwrap_err();
    assert!(matches!(e.kind, Kind::UserError));
    assert!(e.message.contains("RNE ファイルが見つかりません"), "{}", e.message);
    assert!(e.message.contains("ID・パスワードが未登録"), "{}", e.message);
}

#[test]
fn symnavi_defaults_same_as_rneconverter() {
    let c = actuals::app::symnavi::Config::default();
    assert_eq!((c.exe.as_str(), c.server.as_str(), c.args.as_str()), (r"C:\NAVICL\bin\SymNavi.exe", "NlmFaNgyNavd", "-d -u"));
    assert_eq!((c.receive.as_str(), c.dde_client.as_str(), c.save_format.as_str(), c.excel_fallback, c.reuse_session), ("api", "python", "BIFF", true, true));
}

/// SymNavi の処理中に --stop --force: 動いている側は「止める」と答えてデータ更新を中断し、取り出しの途中の物を取り込まない。
/// 次のデータ更新は、その回に取り出した物だけを取り込む（前の途中の物が混ざらない）
#[test]
fn force_stop_during_symnavi_leaves_nothing_mixed() {
    let _g = one();
    let (h, _, _) = update_home("upforce", true);
    let paths = Paths::new(&h.home);
    let app = actuals::web::WebApp::new(paths.clone(), false);
    let work = h.tmp.0.join("work");
    let g = golden();
    let (svc2, g2, work2) = (app.service.clone(), g.clone(), work.clone());
    *app.service.extract.lock().unwrap() = Some(std::sync::Arc::new(move |_: &actuals::app::symnavi::ExtractOptions, report: actuals::app::runner::Report| {
        // SymNavi が保存の途中（書きかけの xls が残る）
        std::fs::create_dir_all(&work2).unwrap();
        std::fs::write(work2.join("梱包実績(当月_倉入れ日付順).xls"), b"half").unwrap();
        report(Some(0.4), "SymNavi の結果を待っています");
        for _ in 0..200 {
            if svc2.rne.cancelled() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // 中断の直後に取り出しが終わってしまった（いちばん悪い場合）
        Ok((header(&g2), rows(&g2, 0, 50)))
    }));
    app.service.run_update().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(app.service.rne.running());
    assert!(app.busy_reason().unwrap().contains("データ更新"));
    // 強制しない --stop は 3（処理中）
    std::fs::create_dir_all(paths.runtime()).unwrap();
    let ask = |force: bool| {
        actuals::control::write_json(&actuals::control::request_file(&paths), &json!({"id": "a", "force": force, "nonce": app.nonce}));
        app.handle_stop_request();
        actuals::control::read_json(&actuals::control::reply_file(&paths)).unwrap()
    };
    assert_eq!(ask(false)["code"], json!(3));
    assert!(app.service.rne.running());
    // --force は止める（中断してから終わる）
    assert_eq!(ask(true)["code"], json!(0));
    wait_done(&app.service);
    let st = app.service.rne.status();
    assert_eq!(st["ok"], json!(false), "{st:?}");
    assert_eq!(app.service.history().summary().unwrap()["lots"], json!(0), "中断した回の物を取り込んだ");
    // 次のデータ更新: その回の物だけ（書きかけの xls が残っていても混ざらない）
    let svc = std::sync::Arc::new(h.svc());
    *svc.extract.lock().unwrap() = Some(std::sync::Arc::new(move |_: &actuals::app::symnavi::ExtractOptions, _: actuals::app::runner::Report| {
        Ok((header(&g), rows(&g, 100, 110)))
    }));
    svc.run_update().unwrap();
    wait_done(&svc);
    assert_eq!(svc.rne.status()["ok"], json!(true));
    assert_eq!(svc.history().summary().unwrap()["lots"], json!(10));
}
