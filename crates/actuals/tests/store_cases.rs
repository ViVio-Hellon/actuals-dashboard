//! 共有フォルダへの保存（複数 PC・同時保存・古いロック・届かない時）と、ツールのフォルダの設定・ログイン
//! （Python 版 tests/test_stores.py・test_shared_settings.py を 1 件ずつ移したもの）。
//! PC ごとに手元の写しの場所（cache）を分けて、2 台の PC を再現する。
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use actuals::app::credentials as CR;
use actuals::app::error::Kind;
use actuals::app::paths_check as P;
use actuals::app::settings::{Paths, Settings};
use actuals::app::stores::{HistoryStore, MasterStore};
use actuals::core::columns as C;
use actuals::core::conditions::default_conditions;
use actuals::core::engine::Raw;
use actuals::core::value::Value;
use serde_json::{json, Map, Value as J};

/// 環境変数（ACTUALS_TOOL_CONFIG）を替える試験は 1 本ずつ
static ENV: Mutex<()> = Mutex::new(());

fn env_lock() -> MutexGuard<'static, ()> {
    ENV.lock().unwrap_or_else(|e| e.into_inner())
}

struct Tmp(PathBuf);

impl Tmp {
    fn new() -> Tmp {
        let p = std::env::temp_dir().join(format!("actuals-test-{:016x}", rand_u64()));
        std::fs::create_dir_all(&p).unwrap();
        Tmp(p)
    }
    fn share(&self) -> PathBuf {
        self.0.join("share")
    }
    fn master(&self, pc: &str, lock_wait: f64) -> MasterStore {
        MasterStore::new(&self.share(), self.0.join(pc).join("cache"), lock_wait)
    }
    fn history(&self, pc: &str) -> HistoryStore {
        HistoryStore::new(&self.share(), self.0.join(pc).join("cache"), 10.0)
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn rand_u64() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let t = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos() as u64;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    t ^ (N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) << 48) ^ (std::process::id() as u64) << 32
}

fn golden() -> J {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/golden_202206.json");
    serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
}

fn header(g: &J) -> Vec<String> {
    g["header"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
}

fn rows(g: &J) -> Vec<Raw> {
    g["rows"].as_array().unwrap().iter()
        .map(|r| r.as_object().unwrap().iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect())
        .collect()
}

fn meta() -> actuals::app::stores::ImportMeta {
    actuals::app::stores::ImportMeta { kind: "test".into(), source: "s".into(), ..Default::default() }
}

// ================================================================ MasterTests
#[test]
fn test_initial_conditions_and_rev() {
    let t = Tmp::new();
    let a = t.master("A", 10.0);
    a.ensure().unwrap();
    let cs = a.conditions().unwrap();
    assert_eq!(cs.rev, 1);
    assert_eq!(cs.rows, default_conditions().rows);
}

#[test]
fn test_conflict_between_pcs() {
    let t = Tmp::new();
    let (a, b) = (t.master("A", 10.0), t.master("B", 10.0));
    a.ensure().unwrap();
    let (mut ca, mut cb) = (a.conditions().unwrap(), b.conditions().unwrap());
    ca.rows[0].set("name", Value::text("丸徳A"));
    a.save_conditions(&ca, ca.rev, "").unwrap();
    cb.rows[0].set("name", Value::text("丸徳B"));
    let e = b.save_conditions(&cb, cb.rev, "").unwrap_err();
    assert_eq!(e.kind, Kind::Conflict);
    assert_eq!(b.conditions().unwrap().rows[0].name(), "丸徳A");
    assert_eq!(b.conditions().unwrap().rev, 2);
}

#[test]
fn test_override_seen_check() {
    let t = Tmp::new();
    let (a, b) = (t.master("A", 10.0), t.master("B", 10.0));
    a.set_override("L1", Some(3), "理由", None).unwrap();
    assert_eq!(b.set_override("L1", Some(5), "", None).unwrap_err().kind, Kind::Conflict);
    b.set_override("L1", Some(5), "", Some(3)).unwrap();
    assert_eq!(a.overrides().unwrap()["L1"]["grp"], json!(5));
    a.set_override("L1", None, "", Some(5)).unwrap();
    assert!(!b.overrides().unwrap().contains_key("L1"));
    assert_eq!(a.audit(10, Some("override")).unwrap().len(), 3);
}

#[test]
fn test_override_validation() {
    let t = Tmp::new();
    let a = t.master("A", 10.0);
    assert_eq!(a.set_override("L1", Some(16), "", None).unwrap_err().kind, Kind::ValueError);
    assert_eq!(a.set_override("", Some(1), "", None).unwrap_err().kind, Kind::ValueError);
}

#[test]
fn test_concurrent_writes_do_not_lose_updates() {
    let t = Tmp::new();
    let a = std::sync::Arc::new(t.master("A", 20.0));
    let b = std::sync::Arc::new(t.master("B", 20.0));
    a.ensure().unwrap();
    let mut hs = Vec::new();
    for (st, prefix) in [(a.clone(), "A"), (b.clone(), "B")] {
        hs.push(std::thread::spawn(move || -> Vec<String> {
            let mut errs = Vec::new();
            for i in 0..15 {
                if let Err(e) = st.set_override(&format!("{prefix}{i}"), Some(1), "", None) {
                    errs.push(e.message);
                }
            }
            errs
        }));
    }
    let errors: Vec<String> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(a.overrides().unwrap().len(), 30);
}

#[test]
fn test_busy_lock_and_stale_lock() {
    let t = Tmp::new();
    let mut a = t.master("A", 0.5);
    a.file.lock_stale_sec = 60.0;
    a.ensure().unwrap();
    let lock = a.file.lock_path();
    std::fs::write(&lock, r#"{"pc": "PC-X", "user": "u", "at": "now"}"#).unwrap();
    let e = a.set_override("L1", Some(1), "", None).unwrap_err();
    assert_eq!(e.kind, Kind::SharedBusy);
    assert!(e.message.contains("PC-X"));
    // 落ちた PC が残したロック → 時間が過ぎたら外して進む
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(600);
    std::fs::File::options().write(true).open(&lock).unwrap().set_modified(old).unwrap();
    a.set_override("L1", Some(1), "", None).unwrap();
    assert!(!lock.exists());
}

#[test]
fn test_backup_created() {
    let t = Tmp::new();
    let a = t.master("A", 10.0);
    a.ensure().unwrap();
    a.set_override("L1", Some(1), "", None).unwrap();
    let found = std::fs::read_dir(t.share().join("backup")).unwrap().flatten()
        .any(|e| { let n = e.file_name().to_string_lossy().to_string(); n.starts_with("actuals_master_") && n.ends_with(".sqlite3") });
    assert!(found);
}

#[test]
fn test_unreachable_share_reads_last_copy() {
    let t = Tmp::new();
    let a = t.master("A", 10.0);
    a.ensure().unwrap();
    let mut cs = a.conditions().unwrap();
    cs.rows[0].set("name", Value::text("控えの名前"));
    a.save_conditions(&cs, cs.rev, "").unwrap();
    std::fs::remove_dir_all(t.share()).unwrap();
    assert_eq!(a.conditions().unwrap().rows[0].name(), "控えの名前");
}

// ================================================================ HistoryTests
#[test]
fn test_merge_accumulates_by_lot() {
    let t = Tmp::new();
    let g = golden();
    let (hd, rs) = (header(&g), rows(&g));
    let h = t.history("A");
    let r1 = h.merge(&hd, &rs[..500], &meta()).unwrap();
    assert_eq!((r1["added"].as_i64(), r1["changed"].as_i64()), (Some(500), Some(0)));
    let mut changed: Vec<Raw> = rs[400..600].to_vec();
    changed[0].insert(C::WEIGHT.into(), Value::Int(9999));
    let r2 = h.merge(&hd, &changed, &meta()).unwrap();
    assert_eq!((r2["added"].as_i64(), r2["changed"].as_i64(), r2["same"].as_i64()), (Some(100), Some(1), Some(99)));
    assert_eq!(h.summary().unwrap()["lots"], json!(600));
    let lot = changed[0][C::LOT].py_str();
    assert_eq!(h.lot(&lot).unwrap().unwrap().data[C::WEIGHT], Value::Int(9999));
}

#[test]
fn test_months_and_order() {
    let t = Tmp::new();
    let g = golden();
    let h = t.history("A");
    h.merge(&header(&g), &rows(&g), &meta()).unwrap();
    let got = h.lots_in_months("genba", &["2022-06".to_string()]).unwrap();
    assert_eq!(got.len(), 973);
    let expect: Vec<String> = g["rows"].as_array().unwrap().iter()
        .filter(|r| r[C::BOX_DATE].as_str().unwrap_or("").starts_with("2022-06"))
        .map(|r| r[C::LOT].as_str().unwrap().to_string()).collect();
    assert_eq!(got.iter().map(|r| r[C::LOT].py_str()).collect::<Vec<_>>(), expect);
}

#[test]
fn test_missing_columns_rejected() {
    let t = Tmp::new();
    let h = t.history("A");
    let mut r = Raw::new();
    r.insert(C::LOT.into(), Value::text("A"));
    r.insert(C::WEIGHT.into(), Value::Int(1));
    let e = h.merge(&[C::LOT.into(), C::WEIGHT.into()], &[r], &meta()).unwrap_err();
    assert_eq!(e.kind, Kind::ImportError);
    assert!(e.message.contains(C::BOX_DATE));
}

#[test]
fn test_duplicates_in_one_import() {
    let t = Tmp::new();
    let g = golden();
    let rs = rows(&g);
    let mut second = rs[0].clone();
    second.insert(C::WEIGHT.into(), Value::Int(1));
    let h = t.history("A");
    let r = h.merge(&header(&g), &[rs[0].clone(), second], &meta()).unwrap();
    assert_eq!((r["rows"].as_i64(), r["duplicates"].as_i64()), (Some(1), Some(1)));
    assert_eq!(h.lot(&rs[0][C::LOT].py_str()).unwrap().unwrap().data[C::WEIGHT], Value::Int(1));
}

#[test]
fn test_second_pc_sees_new_data() {
    let t = Tmp::new();
    let g = golden();
    let (hd, rs) = (header(&g), rows(&g));
    let (a, b) = (t.history("A"), t.history("B"));
    a.merge(&hd, &rs[..10], &meta()).unwrap();
    assert_eq!(b.summary().unwrap()["lots"], json!(10));
    a.merge(&hd, &rs[10..20], &meta()).unwrap();
    assert_eq!(b.summary().unwrap()["lots"], json!(20));
}

#[test]
fn test_stored_json_same_as_python() {
    // 蓄積のロットは JSON の文字で「変わったか」を比べる。Python 版が書いた形と 1 文字も違えない
    let t = Tmp::new();
    let g = golden();
    let h = t.history("A");
    h.merge(&header(&g), &rows(&g)[..1], &meta()).unwrap();
    let conn = rusqlite::Connection::open(t.share().join("actuals_history.sqlite3")).unwrap();
    let data: String = conn.query_row("SELECT data FROM lots", [], |r| r.get(0)).unwrap();
    let want = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/reference/stored_lot.json")).unwrap();
    assert_eq!(data, want.trim_end_matches('\n'));
}

// ================================================================ SharedSettings
struct ToolEnv {
    _g: MutexGuard<'static, ()>,
    t: Tmp,
    tool: PathBuf,
    pc1: Paths,
    pc2: Paths,
}

impl ToolEnv {
    fn new() -> ToolEnv {
        let g = env_lock();
        let t = Tmp::new();
        let tool = t.0.join("共有").join("ツール").join("config");
        std::env::set_var("ACTUALS_TOOL_CONFIG", &tool);
        let (pc1, pc2) = (Paths::new(t.0.join("pc1")), Paths::new(t.0.join("pc2")));
        ToolEnv { _g: g, t, tool, pc1, pc2 }
    }
}

impl Drop for ToolEnv {
    fn drop(&mut self) {
        std::env::remove_var("ACTUALS_TOOL_CONFIG");
    }
}

fn changes(pairs: &[(&str, &str)]) -> Map<String, J> {
    pairs.iter().map(|(k, v)| (k.to_string(), json!(v))).collect()
}

#[test]
fn test_save_on_one_pc_is_seen_on_another() {
    let e = ToolEnv::new();
    let s1 = Settings::new(&e.pc1);
    s1.save(&changes(&[("shared_dir", r"\\srv\share\actuals"), ("rne_path", r"\\srv\rne\梱包実績.RNE")]), &s1.revision()).unwrap();
    let saved: J = serde_json::from_str(&std::fs::read_to_string(e.tool.join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved["shared_dir"], json!(r"\\srv\share\actuals"));
    assert!(saved.get("symnavi_exe").is_some());
    let s2 = Settings::new(&e.pc2);
    assert_eq!(s2.load()["rne_path"], json!(r"\\srv\rne\梱包実績.RNE"));
    assert!(!e.pc1.config().join("settings.json").exists());
    assert_eq!(PathBuf::from(s2.resolved()["export_dir"].as_str().unwrap()), e.pc2.base.join("export"));
}

#[test]
fn test_settings_file_same_as_python() {
    // Python 版の json.dumps(cur, ensure_ascii=False, indent=2) と同じ文字
    let e = ToolEnv::new();
    let s1 = Settings::new(&e.pc1);
    s1.save(&changes(&[("shared_dir", r"\\srv\share\actuals")]), &s1.revision()).unwrap();
    let got = std::fs::read_to_string(e.tool.join("settings.json")).unwrap();
    let want = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/reference/settings_saved.json")).unwrap();
    // 正解は改行を \n にそろえて置いてある（Python 版は Windows では \r\n で書く。Rust 版も同じ）
    let want = want.trim_end_matches(['\r', '\n']).replace("\r\n", "\n");
    assert_eq!(got, if cfg!(windows) { want.replace('\n', "\r\n") } else { want });
    let _ = &e.t;
}

#[test]
fn test_old_local_settings_are_not_used() {
    let e = ToolEnv::new();
    std::fs::create_dir_all(e.pc1.config()).unwrap();
    std::fs::write(e.pc1.config().join("settings.json"), r#"{"shared_dir": "C:/old"}"#).unwrap();
    assert_eq!(Settings::new(&e.pc1).load()["shared_dir"], json!(""));
}

#[test]
fn test_settings_conflict_and_input() {
    let e = ToolEnv::new();
    let s = Settings::new(&e.pc1);
    let rev = s.revision();
    s.save(&changes(&[("shared_dir", "x")]), &rev).unwrap();
    assert_eq!(s.save(&changes(&[("shared_dir", "y")]), &rev).unwrap_err().kind, Kind::SettingsError);
    let rev = s.revision();
    assert_eq!(s.save(&changes(&[("startup_wait_sec", "abc")]), &rev).unwrap_err().kind, Kind::SettingsInputError);
    assert_eq!(s.save(&changes(&[("result_wait_sec", "0")]), &rev).unwrap_err().kind, Kind::SettingsInputError);
    assert_eq!(s.save(&changes(&[("log_dir", "logs")]), &rev).unwrap_err().kind, Kind::SettingsInputError);
    let (_, lines) = s.save(&changes(&[("startup_wait_sec", "30")]), &rev).unwrap();
    assert_eq!(lines, vec!["startup_wait_sec: 20 → 30".to_string()]);
    assert_eq!(s.load()["startup_wait_sec"], json!(30));
}

#[test]
fn test_login_registered_once_for_all_pcs() {
    let e = ToolEnv::new();
    CR::save(&e.pc1, "user1", "pw1").unwrap();
    assert!(e.tool.join("credentials.json").exists());
    let st = CR::status(&e.pc2);
    assert_eq!((st["ready"].as_bool(), st["id"].as_str()), (Some(true), Some("user1")));
    assert!(st["source"].as_str().unwrap().contains("全 PC 共通"));
    assert!(!st.to_string().contains("pw1"));
}

#[test]
fn test_old_local_login_still_used_until_registered() {
    let e = ToolEnv::new();
    std::fs::create_dir_all(e.pc1.config()).unwrap();
    std::fs::write(e.pc1.config().join("credentials.json"), r#"{"id": "old", "pass": "p"}"#).unwrap();
    assert_eq!(CR::status(&e.pc1)["id"], json!("old"));
    CR::save(&e.pc2, "new", "p2").unwrap();
    assert_eq!(CR::status(&e.pc1)["id"], json!("new"));
}

#[test]
fn test_pc_without_symnavi_is_warned_in_settings() {
    // データ更新を止める側（service.run_update）は第 3 段の試験で確かめる
    let e = ToolEnv::new();
    let mut v = Map::new();
    v.insert("symnavi_exe".into(), json!(e.t.0.join("無い").join("SymNavi.exe").to_string_lossy()));
    let r = &P::check_all(&v, &e.pc1)["symnavi_exe"];
    assert_eq!(r["state"], json!("warn"));
    assert!(r["message"].as_str().unwrap().contains("この PC ではデータ更新は使えません"));
}
