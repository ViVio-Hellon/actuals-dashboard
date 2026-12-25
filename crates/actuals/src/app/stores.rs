//! 共有に置く 2 つのファイル（Python 版 stores.py の移植。表の形・JSON の形は前と同じ）。
//!
//! actuals_master.sqlite3   条件表（旧 設定シート）・手動訂正（ロット番号で保持）・変更履歴
//! actuals_history.sqlite3  取り込んだ倉入実績（ロット番号ごとに蓄積）・取り込みの記録
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use rusqlite::types::ValueRef;
use rusqlite::{params, Connection, OptionalExtension, Row as SqlRow};
use serde_json::{json, Map, Value as J};

use super::error::{AppError, Kind, Result};
use super::pyjson::dumps_sorted;
use super::sharedfile::{now_text, who_pc, who_user, SharedFile};
use crate::core::columns as C;
use crate::core::conditions::{default_conditions, validate, ConditionSet};
use crate::core::engine::{compute_lot, Raw, Ymd, GENBA, TAIYO};
use crate::core::value::Value;

pub const SCHEMA_VERSION: &str = "1";
pub const MASTER_NAME: &str = "actuals_master.sqlite3";
pub const HISTORY_NAME: &str = "actuals_history.sqlite3";

/// SQLite の 1 行を辞書に（Python の dict(sqlite3.Row)）
pub fn row_map(r: &SqlRow) -> rusqlite::Result<Map<String, J>> {
    let st = r.as_ref();
    let mut m = Map::new();
    for i in 0..st.column_count() {
        let name = st.column_name(i)?.to_string();
        let v = match r.get_ref(i)? {
            ValueRef::Null => J::Null,
            ValueRef::Integer(n) => json!(n),
            ValueRef::Real(f) => json!(f),
            ValueRef::Text(t) => J::String(String::from_utf8_lossy(t).to_string()),
            ValueRef::Blob(b) => J::String(String::from_utf8_lossy(b).to_string()),
        };
        m.insert(name, v);
    }
    Ok(m)
}

pub fn query_maps(conn: &Connection, sql: &str, args: impl rusqlite::Params) -> Result<Vec<Map<String, J>>> {
    let mut st = conn.prepare(sql)?;
    let rows = st.query_map(args, row_map)?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

// ======================================================================
// 条件表・手動訂正
// ======================================================================
fn master_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
         CREATE TABLE IF NOT EXISTS conditions (id INTEGER PRIMARY KEY CHECK (id = 1), data TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS overrides (
            lot TEXT PRIMARY KEY, grp INTEGER NOT NULL, reason TEXT, by_user TEXT, by_pc TEXT, at TEXT);
         CREATE TABLE IF NOT EXISTS audit (
            id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT, by_user TEXT, by_pc TEXT, kind TEXT, target TEXT,
            before TEXT, after TEXT, note TEXT);",
    )?;
    conn.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('schema', ?)", [SCHEMA_VERSION])?;
    let has: Option<i64> = conn.query_row("SELECT 1 FROM conditions WHERE id = 1", [], |r| r.get(0)).optional()?;
    if has.is_none() {
        let mut cs = default_conditions();
        cs.rev = 1;
        cs.updated_at = now_text();
        cs.updated_by = "初期値（受領ブックの設定シート）".into();
        conn.execute("INSERT INTO conditions (id, data) VALUES (1, ?)", [dumps_sorted(&cs.to_json())])?;
    }
    Ok(())
}

/// 条件表の中身だけ（版番号・保存した人と日時を除く）
fn body(cs: &ConditionSet) -> J {
    let mut d = cs.to_json();
    let m = d.as_object_mut().unwrap();
    for k in ["rev", "updated_at", "updated_by"] {
        m.remove(k);
    }
    d
}

fn audit(conn: &Connection, kind: &str, target: &str, before: &J, after: &J, note: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO audit (at, by_user, by_pc, kind, target, before, after, note) VALUES (?,?,?,?,?,?,?,?)",
        params![now_text(), who_user(), who_pc(), kind, target, dumps_sorted(before), dumps_sorted(after), note],
    )?;
    Ok(())
}

fn current_conditions(conn: &Connection) -> Result<ConditionSet> {
    let data: String = conn.query_row("SELECT data FROM conditions WHERE id=1", [], |r| r.get(0))?;
    Ok(ConditionSet::from_json(&serde_json::from_str(&data)?))
}

/// 手動訂正 1 件（lot, grp, reason, by_user, by_pc, at）
pub type Override = Map<String, J>;

pub fn override_grp(o: &Override) -> Option<i64> {
    o.get("grp").and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
}

pub struct MasterStore {
    pub file: SharedFile,
}

impl MasterStore {
    pub fn new(shared_dir: &Path, cache_dir: PathBuf, lock_wait: f64) -> MasterStore {
        MasterStore { file: SharedFile::new(shared_dir.join(MASTER_NAME), cache_dir, master_schema, lock_wait) }
    }

    // ----- 読む -----
    pub fn conditions(&self) -> Result<ConditionSet> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(default_conditions()) };
            let row: Option<String> = conn.query_row("SELECT data FROM conditions WHERE id = 1", [], |r| r.get(0)).optional()?;
            Ok(match row {
                Some(d) => ConditionSet::from_json(&serde_json::from_str(&d)?),
                None => default_conditions(),
            })
        })
    }

    /// ロット → 訂正（新しい順）
    pub fn overrides(&self) -> Result<IndexMap<String, Override>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(IndexMap::new()) };
            let rows = query_maps(conn, "SELECT * FROM overrides ORDER BY at DESC", [])?;
            Ok(rows.into_iter().map(|r| (r["lot"].as_str().unwrap_or("").to_string(), r)).collect())
        })
    }

    pub fn audit(&self, limit: i64, kind: Option<&str>) -> Result<Vec<Map<String, J>>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(Vec::new()) };
            match kind {
                Some(k) => query_maps(conn, "SELECT * FROM audit WHERE kind = ? ORDER BY id DESC LIMIT ?", params![k, limit]),
                None => query_maps(conn, "SELECT * FROM audit ORDER BY id DESC LIMIT ?", params![limit]),
            }
        })
    }

    /// 共有のファイルがまだ無ければ初期値で作る
    pub fn ensure(&self) -> Result<()> {
        if !self.file.shared.exists() {
            self.file.write("条件表の初期値", |_| Some(0), |_| Ok(()))?;
        }
        Ok(())
    }

    // ----- 書く -----
    /// この PC に貯めた手動訂正・条件表を共有へ移す。**共有にある物は上書きしない**
    pub fn absorb(&self, overrides: &[Override], conditions: Option<&ConditionSet>, note: &str) -> Result<J> {
        self.file.write("この PC の手動訂正・条件表を共有へ", |r: &J| r["overrides_added"].as_i64(), |conn| {
            let (mut added, mut kept) = (0, 0);
            for o in overrides {
                let lot = o.get("lot").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let has: Option<i64> = conn.query_row("SELECT 1 FROM overrides WHERE lot = ?", [&lot], |r| r.get(0)).optional()?;
                if has.is_some() {
                    kept += 1;
                    continue;
                }
                let mut rec = Map::new();
                for k in ["lot", "grp", "reason", "by_user", "by_pc", "at"] {
                    rec.insert(k.into(), o.get(k).cloned().unwrap_or(J::Null));
                }
                conn.execute(
                    "INSERT INTO overrides (lot, grp, reason, by_user, by_pc, at) VALUES (?,?,?,?,?,?)",
                    params![sql_v(&rec["lot"]), sql_v(&rec["grp"]), sql_v(&rec["reason"]), sql_v(&rec["by_user"]), sql_v(&rec["by_pc"]), sql_v(&rec["at"])],
                )?;
                audit(conn, "override", &lot, &J::Null, &J::Object(rec), note)?;
                added += 1;
            }
            let mut cond = "none";
            if let Some(c) = conditions {
                let cur = current_conditions(conn)?;
                if body(&cur) == body(c) {
                    cond = "same";
                } else if cur.updated_by.starts_with("初期値") {
                    let mut new = ConditionSet::from_json(&c.to_json());
                    new.rev = cur.rev + 1;
                    new.updated_at = now_text();
                    new.updated_by = format!("{} {}（{note}）", who_pc(), who_user()).trim().to_string();
                    conn.execute("UPDATE conditions SET data = ? WHERE id = 1", [dumps_sorted(&new.to_json())])?;
                    audit(conn, "conditions", &format!("rev {}", new.rev), &cur.to_json(), &new.to_json(), note)?;
                    cond = "copied";
                } else {
                    cond = "kept";
                }
            }
            Ok(json!({"overrides_added": added, "overrides_kept": kept, "conditions": cond}))
        })
    }

    pub fn save_conditions(&self, cs: &ConditionSet, base_rev: i64, note: &str) -> Result<ConditionSet> {
        let problems = validate(cs);
        if !problems.is_empty() {
            let mut e = AppError::new(Kind::ConditionError, problems.join("\n"));
            e.problems = problems;
            return Err(e);
        }
        let n = cs.rows.len() as i64;
        self.file.write("条件表", |_| Some(n), |conn| {
            let cur = current_conditions(conn)?;
            if cur.rev != base_rev {
                return Err(AppError::new(Kind::Conflict, format!(
                    "条件表は {} に {} が保存しています。最新を読み込んでから、もう一度変更してください。", cur.updated_at, cur.updated_by))
                    .with_current(cur.to_json()));
            }
            let mut new = ConditionSet::from_json(&cs.to_json());
            new.rev = cur.rev + 1;
            new.updated_at = now_text();
            new.updated_by = format!("{} {}", who_pc(), who_user()).trim().to_string();
            conn.execute("UPDATE conditions SET data = ? WHERE id = 1", [dumps_sorted(&new.to_json())])?;
            audit(conn, "conditions", &format!("rev {}", new.rev), &cur.to_json(), &new.to_json(), note)?;
            Ok(new)
        })
    }

    /// 手動訂正を付ける（grp=None で外す）。seen は画面が見ていた値（別の人の変更を上書きしない）
    pub fn set_override(&self, lot: &str, grp: Option<i64>, reason: &str, seen: Option<i64>) -> Result<Option<Override>> {
        let lot = lot.trim().to_string();
        if lot.is_empty() {
            return Err(AppError::new(Kind::ValueError, "ロット番号がありません。"));
        }
        if let Some(g) = grp {
            if !(0..=15).contains(&g) {
                return Err(AppError::new(Kind::ValueError, "グループは 1〜15、または 0（集計しない）です。"));
            }
        }
        self.file.write(&format!("手動訂正（{lot}）"), |_| Some(1), |conn| {
            let rows = query_maps(conn, "SELECT * FROM overrides WHERE lot = ?", [&lot])?;
            let row = rows.into_iter().next();
            let cur = row.as_ref().and_then(override_grp);
            if cur != seen {
                return Err(AppError::new(Kind::Conflict, format!(
                    "このロットの訂正は、別の PC で変更されています（いま: {}）。表示を読み直してから、もう一度操作してください。",
                    cur.map(|c| c.to_string()).unwrap_or_else(|| "なし".into())))
                    .with_current(cur.map(|c| json!(c)).unwrap_or(J::Null)));
            }
            let after = match grp {
                None => {
                    conn.execute("DELETE FROM overrides WHERE lot = ?", [&lot])?;
                    None
                }
                Some(g) => {
                    let mut a = Map::new();
                    a.insert("lot".into(), json!(lot));
                    a.insert("grp".into(), json!(g));
                    a.insert("reason".into(), json!(reason));
                    a.insert("by_user".into(), json!(who_user()));
                    a.insert("by_pc".into(), json!(who_pc()));
                    a.insert("at".into(), json!(now_text()));
                    conn.execute(
                        "INSERT OR REPLACE INTO overrides (lot, grp, reason, by_user, by_pc, at) VALUES (?,?,?,?,?,?)",
                        params![lot, g, reason, who_user(), who_pc(), a["at"].as_str()],
                    )?;
                    Some(a)
                }
            };
            audit(conn, "override", &lot, &row.map(J::Object).unwrap_or(J::Null), &after.clone().map(J::Object).unwrap_or(J::Null), "")?;
            Ok(after)
        })
    }

    /// 旧ブックの修正シート A 列を取り込む（既にある訂正は上書きしない）
    pub fn import_overrides(&self, items: &IndexMap<String, Value>, note: &str) -> Result<i64> {
        self.file.write("手動訂正（旧ブックから）", |n: &i64| Some(*n), |conn| {
            let mut n = 0;
            for (lot, g) in items {
                let gi = match g {
                    Value::Int(i) => *i,
                    Value::Float(f) => f.trunc() as i64,
                    Value::Bool(b) => *b as i64,
                    Value::Text(s) => match s.trim().parse::<f64>() {
                        Ok(f) if f.is_finite() => f.trunc() as i64,
                        _ => continue,
                    },
                    _ => continue,
                };
                let has: Option<i64> = conn.query_row("SELECT 1 FROM overrides WHERE lot = ?", [lot], |r| r.get(0)).optional()?;
                if has.is_some() {
                    continue;
                }
                let at = now_text();
                conn.execute(
                    "INSERT INTO overrides (lot, grp, reason, by_user, by_pc, at) VALUES (?,?,?,?,?,?)",
                    params![lot, gi, note, who_user(), who_pc(), at],
                )?;
                let rec = json!({"lot": lot, "grp": gi, "reason": note, "by_user": who_user(), "by_pc": who_pc(), "at": at});
                audit(conn, "override", lot, &J::Null, &rec, note)?;
                n += 1;
            }
            Ok(n)
        })
    }
}

/// JSON の値を SQLite に渡す
pub fn sql_v(v: &J) -> rusqlite::types::Value {
    use rusqlite::types::Value as S;
    match v {
        J::Null => S::Null,
        J::Bool(b) => S::Integer(*b as i64),
        J::Number(n) => n.as_i64().map(S::Integer).unwrap_or_else(|| S::Real(n.as_f64().unwrap_or(0.0))),
        J::String(s) => S::Text(s.clone()),
        other => S::Text(other.to_string()),
    }
}

// ======================================================================
// 倉入実績の蓄積
// ======================================================================
fn history_schema(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);
         CREATE TABLE IF NOT EXISTS lots (
            lot TEXT PRIMARY KEY, data TEXT NOT NULL, genba_ym TEXT, taiyo_ym TEXT,
            import_id INTEGER, pos INTEGER, first_import INTEGER, updated_at TEXT);
         CREATE INDEX IF NOT EXISTS ix_lots_genba ON lots (genba_ym);
         CREATE INDEX IF NOT EXISTS ix_lots_taiyo ON lots (taiyo_ym);
         CREATE TABLE IF NOT EXISTS imports (
            id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT, by_user TEXT, by_pc TEXT, kind TEXT, source TEXT,
            fingerprint TEXT, generated_at TEXT, run_id TEXT, rows INTEGER, added INTEGER, changed INTEGER,
            same INTEGER, months TEXT, first_box_end TEXT, note TEXT);
         CREATE TABLE IF NOT EXISTS columns (name TEXT PRIMARY KEY, pos INTEGER);",
    )?;
    conn.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('schema', ?)", [SCHEMA_VERSION])?;
    Ok(())
}

pub fn ym(t: Ymd) -> Option<String> {
    match (t.0, t.1) {
        (Some(y), Some(m)) if y != 0 && m != 0 => Some(format!("{y:04}-{m:02}")),
        _ => None,
    }
}

/// 取り込みの付帯情報
#[derive(Default, Clone)]
pub struct ImportMeta {
    pub kind: String,
    pub source: String,
    pub fingerprint: String,
    pub generated_at: String,
    pub run_id: String,
    pub note: String,
}

/// 蓄積のロット 1 件（data は元の行）
pub struct LotRecord {
    pub lot: String,
    pub data: Raw,
    pub data_json: J,
    pub import_id: J,
    pub updated_at: J,
}

pub fn raw_from_json(j: &J) -> Raw {
    j.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), Value::from_json(v))).collect()).unwrap_or_default()
}

/// Python の str(v).strip()（ロット番号の取り出し）
fn lot_text(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Empty) => String::new(),
        Some(x) => x.py_str().trim().to_string(),
    }
}

pub struct HistoryStore {
    pub file: SharedFile,
}

impl HistoryStore {
    pub fn new(shared_dir: &Path, cache_dir: PathBuf, lock_wait: f64) -> HistoryStore {
        HistoryStore { file: SharedFile::new(shared_dir.join(HISTORY_NAME), cache_dir, history_schema, lock_wait) }
    }

    /// 取り込んだ行をロット番号で蓄積する（同じロットは新しい内容に置き換える。消しはしない）
    pub fn merge(&self, columns: &[String], rows: &[Raw], meta: &ImportMeta) -> Result<J> {
        let missing = C::missing_required(columns.iter().map(|s| s.as_str()));
        if !missing.is_empty() {
            return Err(AppError::new(Kind::ImportError,
                format!("必要な列がありません: {}。RNE の出力列が変わっていないか確認してください。", missing.join("、"))));
        }
        let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut dups = 0;
        let mut clean: Vec<(String, &Raw)> = Vec::new();
        for r in rows {
            let lot = lot_text(r.get(C::LOT));
            if lot.is_empty() {
                continue;
            }
            if let Some(&i) = seen.get(&lot) {
                dups += 1;
                clean[i] = (lot, r);
                continue;
            }
            seen.insert(lot.clone(), clean.len());
            clean.push((lot, r));
        }
        self.file.write("蓄積した実績", |r: &J| r["rows"].as_i64(), |conn| {
            conn.execute(
                "INSERT INTO imports (at, by_user, by_pc, kind, source, fingerprint, generated_at, run_id, rows, note) VALUES (?,?,?,?,?,?,?,?,?,?)",
                params![now_text(), who_user(), who_pc(), meta.kind, meta.source, meta.fingerprint, meta.generated_at, meta.run_id, clean.len() as i64, meta.note],
            )?;
            let imp = conn.last_insert_rowid();
            for (i, name) in columns.iter().enumerate() {
                conn.execute("INSERT OR IGNORE INTO columns (name, pos) VALUES (?, ?)", params![name, i as i64])?;
            }
            let (mut added, mut changed, mut same) = (0i64, 0i64, 0i64);
            let mut months: BTreeSet<String> = BTreeSet::new();
            let mut first_box_end = String::new();
            for (pos, (lot, r)) in clean.iter().enumerate() {
                let mut m = Map::new();
                for k in columns {
                    m.insert(k.clone(), r.get(k).map(|v| v.to_json()).unwrap_or(J::Null));
                }
                let data = dumps_sorted(&J::Object(m));
                let computed = compute_lot(r);
                let (gy, ty) = (ym(computed.ymd(GENBA)), ym(computed.ymd(TAIYO)));
                if pos == 0 {
                    // Python: str(r.get(BOX_END) or "")
                    first_box_end = match r.get(C::BOX_END) {
                        None | Some(Value::Empty) => String::new(),
                        Some(Value::Text(s)) if s.is_empty() => String::new(),
                        Some(Value::Int(0)) | Some(Value::Bool(false)) => String::new(),
                        Some(Value::Float(f)) if *f == 0.0 => String::new(),
                        Some(v) => v.py_str(),
                    };
                }
                for x in [&gy, &ty].into_iter().flatten() {
                    months.insert(x.clone());
                }
                let old: Option<String> = conn.query_row("SELECT data FROM lots WHERE lot = ?", [lot], |r| r.get(0)).optional()?;
                match old {
                    None => {
                        added += 1;
                        conn.execute(
                            "INSERT INTO lots (lot, data, genba_ym, taiyo_ym, import_id, pos, first_import, updated_at) VALUES (?,?,?,?,?,?,?,?)",
                            params![lot, data, gy, ty, imp, pos as i64, imp, now_text()],
                        )?;
                    }
                    Some(o) if o == data => {
                        same += 1;
                        conn.execute("UPDATE lots SET import_id=?, pos=? WHERE lot=?", params![imp, pos as i64, lot])?;
                    }
                    Some(_) => {
                        changed += 1;
                        conn.execute(
                            "UPDATE lots SET data=?, genba_ym=?, taiyo_ym=?, import_id=?, pos=?, updated_at=? WHERE lot=?",
                            params![data, gy, ty, imp, pos as i64, now_text(), lot],
                        )?;
                    }
                }
            }
            let ms: Vec<String> = months.into_iter().collect();
            conn.execute(
                "UPDATE imports SET added=?, changed=?, same=?, months=?, first_box_end=? WHERE id=?",
                params![added, changed, same, ms.join(","), first_box_end, imp],
            )?;
            Ok(json!({"import_id": imp, "rows": clean.len(), "added": added, "changed": changed, "same": same,
                      "duplicates": dups, "months": ms}))
        })
    }

    /// この PC に貯めた実績を共有へ移す。**共有にあるロットは共有のまま**（上書きしない）
    pub fn absorb(&self, lots: &[Map<String, J>], columns: &[String], source: &str) -> Result<J> {
        self.file.write("この PC の実績を共有へ", |r: &J| r["added"].as_i64(), |conn| {
            conn.execute(
                "INSERT INTO imports (at, by_user, by_pc, kind, source, rows, note) VALUES (?,?,?,?,?,?,?)",
                params![now_text(), who_user(), who_pc(), "move", source, lots.len() as i64, "共有フォルダを決める前にこの PC に貯めた分"],
            )?;
            let imp = conn.last_insert_rowid();
            for (i, name) in columns.iter().enumerate() {
                conn.execute("INSERT OR IGNORE INTO columns (name, pos) VALUES (?, ?)", params![name, i as i64])?;
            }
            let (mut added, mut kept) = (0i64, 0i64);
            let mut months: BTreeSet<String> = BTreeSet::new();
            for (pos, r) in lots.iter().enumerate() {
                let lot = r["lot"].as_str().unwrap_or("");
                let has: Option<i64> = conn.query_row("SELECT 1 FROM lots WHERE lot = ?", [lot], |x| x.get(0)).optional()?;
                if has.is_some() {
                    kept += 1;
                    continue;
                }
                let upd = match r.get("updated_at") {
                    Some(J::String(s)) if !s.is_empty() => s.clone(),
                    _ => now_text(),
                };
                conn.execute(
                    "INSERT INTO lots (lot, data, genba_ym, taiyo_ym, import_id, pos, first_import, updated_at) VALUES (?,?,?,?,?,?,?,?)",
                    params![lot, sql_v(&r["data"]), sql_v(&r["genba_ym"]), sql_v(&r["taiyo_ym"]), imp, pos as i64, imp, upd],
                )?;
                for k in ["genba_ym", "taiyo_ym"] {
                    if let Some(s) = r[k].as_str() {
                        if !s.is_empty() {
                            months.insert(s.to_string());
                        }
                    }
                }
                added += 1;
            }
            let ms: Vec<String> = months.into_iter().collect();
            conn.execute("UPDATE imports SET added=?, changed=0, same=?, months=? WHERE id=?", params![added, kept, ms.join(","), imp])?;
            Ok(json!({"rows": lots.len(), "added": added, "kept": kept, "months": ms}))
        })
    }

    // ----- 読む -----
    /// 集計日の年月が months に入るロット（取り込んだ順）
    pub fn lots_in_months(&self, cal: &str, months: &[String]) -> Result<Vec<Raw>> {
        let col = if cal == GENBA { "genba_ym" } else { "taiyo_ym" };
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(Vec::new()) };
            if months.is_empty() {
                return Ok(Vec::new());
            }
            let q = vec!["?"; months.len()].join(",");
            let mut st = conn.prepare(&format!("SELECT data FROM lots WHERE {col} IN ({q}) ORDER BY import_id, pos"))?;
            let rows = st.query_map(rusqlite::params_from_iter(months.iter()), |r| r.get::<_, String>(0))?;
            let mut out = Vec::new();
            for d in rows {
                out.push(raw_from_json(&serde_json::from_str(&d?)?));
            }
            Ok(out)
        })
    }

    pub fn lot(&self, lot: &str) -> Result<Option<LotRecord>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(None) };
            let rows = query_maps(conn, "SELECT * FROM lots WHERE lot = ?", [lot])?;
            let Some(r) = rows.into_iter().next() else { return Ok(None) };
            let dj: J = serde_json::from_str(r["data"].as_str().unwrap_or("{}"))?;
            Ok(Some(LotRecord {
                lot: r["lot"].as_str().unwrap_or("").to_string(),
                data: raw_from_json(&dj),
                data_json: dj,
                import_id: r.get("import_id").cloned().unwrap_or(J::Null),
                updated_at: r.get("updated_at").cloned().unwrap_or(J::Null),
            }))
        })
    }

    pub fn find_lots(&self, text: &str, limit: i64) -> Result<Vec<String>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(Vec::new()) };
            let mut st = conn.prepare("SELECT lot FROM lots WHERE lot LIKE ? ORDER BY lot LIMIT ?")?;
            let rows = st.query_map(params![format!("%{text}%"), limit], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
    }

    pub fn columns(&self) -> Result<Vec<String>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(C::DATA_COLUMNS.iter().map(|s| s.to_string()).collect()) };
            let mut st = conn.prepare("SELECT name FROM columns ORDER BY pos, name")?;
            let got: Vec<String> = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(if got.is_empty() { C::DATA_COLUMNS.iter().map(|s| s.to_string()).collect() } else { got })
        })
    }

    pub fn summary(&self) -> Result<J> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(json!({"lots": 0, "months": [], "imports": [], "last": null})) };
            let n: i64 = conn.query_row("SELECT COUNT(*) FROM lots", [], |r| r.get(0))?;
            let mut months: std::collections::BTreeMap<String, (i64, i64)> = std::collections::BTreeMap::new();
            for (col, key) in [("genba_ym", 0), ("taiyo_ym", 1)] {
                let mut st = conn.prepare(&format!("SELECT {col}, COUNT(*) FROM lots WHERE {col} IS NOT NULL GROUP BY {col} ORDER BY {col}"))?;
                let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
                for x in rows {
                    let (ym, cnt) = x?;
                    let e = months.entry(ym).or_insert((0, 0));
                    if key == 0 { e.0 = cnt } else { e.1 = cnt }
                }
            }
            let imps = query_maps(conn, "SELECT * FROM imports ORDER BY id DESC LIMIT 50", [])?;
            let last = imps.first().cloned().map(J::Object).unwrap_or(J::Null);
            Ok(json!({"lots": n,
                      "months": months.into_iter().map(|(k, (g, t))| json!({"ym": k, "genba": g, "taiyo": t})).collect::<Vec<_>>(),
                      "imports": imps, "last": last}))
        })
    }

    pub fn last_source_fingerprint(&self, source: &str) -> Result<Option<String>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(None) };
            let r: Option<Option<String>> = conn
                .query_row("SELECT fingerprint FROM imports WHERE kind = 'source' AND source = ? ORDER BY id DESC LIMIT 1", [source], |r| r.get(0))
                .optional()?;
            Ok(r.flatten())
        })
    }

    /// 蓄積にあるロット番号すべて（この PC に貯めた分の「新しいロット」を数える）
    pub fn all_lots(&self) -> Result<std::collections::HashSet<String>> {
        self.file.read(|conn| {
            let Some(conn) = conn else { return Ok(Default::default()) };
            let mut st = conn.prepare("SELECT lot FROM lots")?;
            let rows = st.query_map([], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }
}
