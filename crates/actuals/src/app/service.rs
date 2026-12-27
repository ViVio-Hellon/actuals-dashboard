//! 画面から呼ぶ処理（Python 版 actuals/service.py を移したもの）。業務の判断はすべてここから下で行い、画面は描くだけ。
//!
//! 返す値は Python 版と同じ形の JSON（画面の JavaScript はそのまま使う）。
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local};
use indexmap::IndexMap;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value as J};
use sha1::{Digest, Sha1};

use super::credentials;
use super::error::{AppError, Kind, Result};
use super::logsetup::{self, py_str};
use super::runner::UpdateRunner;
use super::settings::{app_info, Paths, Settings};
use super::sharedfile::{replace, who};
use super::stores::{override_grp, query_maps, HistoryStore, ImportMeta, MasterStore, Override};
use crate::core::aggregate::{self as A, Row};
use crate::core::charts;
use crate::core::columns as C;
use crate::core::conditions::{
    blank_warnings, default_conditions, equipment_spec, parse_cell, validate, ConditionSet, FIELDS, GROUP_COUNT, RULE_NOT_HIT,
    RULE_NOT_MATERIAL,
};
use crate::core::engine::{calendar_label, classify, compute_lot, Raw, GENBA, TAIYO};
use crate::core::value::Value;
use crate::core::vba::parse_datetime_str;
use crate::io::{export, source as S, xlsm};

const LOG: &str = "actuals.service";
pub const CALENDARS: [(&str, &str); 2] = [(GENBA, "現場暦"), (TAIYO, "太陽暦")];
pub const COND_EXPORT_NAME: &str = "actualsdashboard_条件表.sqlite3";
/// (出力の列名, 条件表の列, 種類) 種類: text / num
pub const COND_EXPORT_COLUMNS: [(&str, &str, &str); 15] = [
    ("材質", "mat", "text"), ("製造材質", "mmat", "text"),
    ("板厚MIN", "t_min", "num"), ("板厚MAX", "t_max", "num"), ("板厚MAX未満", "t_lt", "num"),
    ("板幅MIN", "w_min", "num"), ("板幅MAX", "w_max", "num"), ("板幅MAX未満", "w_lt", "num"),
    ("板丈MIN", "l_min", "num"), ("板丈MINより大", "l_gt", "num"), ("板丈MAX", "l_max", "num"), ("板丈MAX未満", "l_lt", "num"),
    ("単重MIN", "wt_min", "num"), ("単重MAX", "wt_max", "num"), ("単重MAX未満", "wt_lt", "num"),
];

fn user(m: impl Into<String>) -> AppError {
    AppError::new(Kind::UserError, m)
}

pub fn calendars_json() -> J {
    J::Object(CALENDARS.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

fn is_cal(cal: &str) -> bool {
    CALENDARS.iter().any(|(k, _)| *k == cal)
}

fn ym(y: i32, m: i32) -> String {
    format!("{y:04}-{m:02}")
}

pub fn shift_month(y: i32, m: i32, k: i32) -> (i32, i32) {
    let i = y * 12 + (m - 1) + k;
    (i.div_euclid(12), i.rem_euclid(12) + 1)
}

pub fn fiscal_year_of(y: i32, m: i32) -> i32 {
    if m >= 4 { y } else { y - 1 }
}

/// グループの選び方（全部 = "all"）
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sel {
    All,
    Group(i64),
}

impl Sel {
    pub fn parse(v: &J) -> Result<Sel> {
        match v {
            J::String(s) if s == "all" => Ok(Sel::All),
            J::String(s) => s.trim().parse::<i64>().map(Sel::Group).map_err(|_| AppError::new(Kind::ValueError, format!("invalid literal for int() with base 10: '{s}'"))),
            J::Number(n) => Ok(Sel::Group(n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64))),
            J::Bool(b) => Ok(Sel::Group(*b as i64)),
            _ => Err(AppError::new(Kind::ValueError, "グループの指定が不正です。")),
        }
    }
    fn opt(self) -> Option<i64> {
        match self {
            Sel::All => None,
            Sel::Group(g) => Some(g),
        }
    }
    fn json(self) -> J {
        match self {
            Sel::All => json!("all"),
            Sel::Group(g) => json!(g),
        }
    }
}

/// 表示用の値（日時は yyyy/mm/dd hh:mm:ss）
pub fn t(v: Option<&Value>) -> J {
    match v {
        None => J::Null,
        Some(Value::Date(d)) => json!(d.format("%Y/%m/%d %H:%M:%S").to_string()),
        Some(x) => x.to_json(),
    }
}

fn opt<T: serde::Serialize>(v: Option<T>) -> J {
    v.map(|x| json!(x)).unwrap_or(J::Null)
}

fn rules_json(table: &[(&str, &str)]) -> J {
    J::Object(table.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

fn rule_text(table: &[(&str, &str)], key: &str) -> String {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| v.to_string()).unwrap_or_default()
}

fn obj(j: J) -> Map<String, J> {
    match j {
        J::Object(m) => m,
        _ => Map::new(),
    }
}

struct Stores {
    key: (String, String),
    master: Arc<MasterStore>,
    history: Arc<HistoryStore>,
}

type RowsKey = (String, String, i64, String, Vec<String>);

pub struct Service {
    pub paths: Paths,
    pub settings: Settings,
    pub rne: UpdateRunner,
    stores: RwLock<Option<Stores>>,
    cache: Mutex<Vec<(RowsKey, Arc<Vec<Row>>)>>,
    import_mu: Mutex<()>,
    /// 試験用: SymNavi の取り出しを差し替える（Python 版の試験の rne_runner.extract_rows の差し替えにあたる）
    pub extract: Mutex<Option<Extract>>,
}

pub type Extract = Arc<dyn Fn(&super::symnavi::ExtractOptions, super::runner::Report) -> Result<(Vec<String>, Vec<Raw>)> + Send + Sync>;

impl Service {
    pub fn new(paths: Paths) -> Service {
        let svc = Service {
            settings: Settings::new(&paths),
            paths,
            rne: UpdateRunner::new(super::symnavi::kill_children),
            stores: RwLock::new(None),
            cache: Mutex::new(Vec::new()),
            import_mu: Mutex::new(()),
            extract: Mutex::new(None),
        };
        svc.open_stores();
        svc
    }

    // ---------- 置き場所 ----------
    fn open_stores(&self) {
        let s = self.settings.resolved();
        let shared = s["shared_dir"].as_str().unwrap_or("").to_string();
        let key = (shared.clone(), s.get("lock_wait_sec").map(|v| v.to_string()).unwrap_or_default());
        if self.stores.read().unwrap().as_ref().map(|x| x.key == key).unwrap_or(false) {
            return;
        }
        let lw = s.get("lock_wait_sec").and_then(|v| v.as_f64()).filter(|x| *x != 0.0).unwrap_or(10.0);
        // 写しは置き場所ごとに分ける（② を変えた直後に、前の置き場所の写しを読まない）
        let abs = std::path::absolute(Path::new(&shared)).unwrap_or_else(|_| PathBuf::from(&shared));
        let h = Sha1::digest(abs.to_string_lossy().to_lowercase().as_bytes());
        let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
        let cache = self.paths.cache().join("shared").join(&hex[..12]);
        let master = Arc::new(MasterStore::new(Path::new(&shared), cache.clone(), lw));
        let history = Arc::new(HistoryStore::new(Path::new(&shared), cache, lw));
        *self.stores.write().unwrap() = Some(Stores { key, master: master.clone(), history });
        self.cache.lock().unwrap().clear();
        // 共有に条件表がまだ無ければ初期値（受領ブックの設定シート）で作る
        if let Err(e) = master.ensure() {
            if matches!(e.kind, Kind::SharedBusy | Kind::SharedUnreachable) {
                logsetup::warning(LOG, format!("条件表を用意できません（読むときは初期値を使って続けます）: {}", e.message));
            } else {
                logsetup::exception(LOG, "条件表を用意できません", &e);
            }
        }
    }

    pub fn master(&self) -> Arc<MasterStore> {
        self.stores.read().unwrap().as_ref().unwrap().master.clone()
    }

    pub fn history(&self) -> Arc<HistoryStore> {
        self.stores.read().unwrap().as_ref().unwrap().history.clone()
    }

    pub fn conf(&self) -> Map<String, J> {
        self.open_stores();
        self.settings.resolved()
    }

    pub fn clear_cache(&self) {
        self.cache.lock().unwrap().clear();
    }

    // ---------- 判定済みの行（キャッシュ） ----------
    fn rows(&self, cal: &str, months: &[String]) -> Result<(Arc<Vec<Row>>, ConditionSet)> {
        let (master, history) = (self.master(), self.history());
        let cs = master.conditions()?; // 共有の変化はここと次の行で手元に写る
        history.file.refresh();
        let key: RowsKey = (history.file.fingerprint(), master.file.fingerprint(), cs.rev, cal.to_string(), months.to_vec());
        {
            let mut c = self.cache.lock().unwrap();
            if let Some(i) = c.iter().position(|(k, _)| *k == key) {
                let item = c.remove(i);
                let rows = item.1.clone();
                c.push(item);
                return Ok((rows, cs));
            }
        }
        let t0 = Instant::now();
        let raws = history.lots_in_months(cal, months)?;
        let ov: HashMap<String, i64> = master.overrides()?.iter().filter_map(|(k, v)| override_grp(v).map(|g| (k.clone(), g))).collect();
        let label = if is_cal(cal) { calendar_label(cal).to_string() } else { cal.to_string() };
        logsetup::loaded(&format!("集計に使うロット（{label} {}）", months.join(",")), &history.file.shared, Some(raws.len() as i64),
                         t0.elapsed().as_secs_f64(), logsetup::fields(&[("overrides", json!(ov.len())), ("conditions_rev", json!(cs.rev))]));
        let rows = Arc::new(A::make_rows(&raws, &cs, &ov));
        let mut c = self.cache.lock().unwrap();
        c.push((key, rows.clone()));
        while c.len() > 12 {
            c.remove(0);
        }
        Ok((rows, cs))
    }

    // ---------- 状態 ----------
    /// 旧 VBA: DATA 先頭行の BOX実績_作業終了_年月日時分秒 の年月
    pub fn default_month(&self, summary: &J) -> (i32, i32) {
        let fbe = summary["last"]["first_box_end"].as_str().unwrap_or("");
        if let Some(dt) = parse_datetime_str(fbe) {
            return (dt.year(), dt.month() as i32);
        }
        if let Some(last) = summary["months"].as_array().and_then(|a| a.last()) {
            let s = last["ym"].as_str().unwrap_or("");
            if let Some((y, m)) = s.split_once('-') {
                if let (Ok(y), Ok(m)) = (y.parse(), m.parse()) {
                    return (y, m);
                }
            }
        }
        let d = Local::now().date_naive();
        (d.year(), d.month() as i32)
    }

    pub fn state(&self) -> Result<J> {
        let s = self.conf();
        let info = app_info();
        let (master, history) = (self.master(), self.history());
        let summary = history.summary()?;
        let (y, m) = self.default_month(&summary);
        let cs = master.conditions()?;
        let stale = master.file.stale() || history.file.stale();
        let err = { let a = master.file.last_error(); if a.is_empty() { history.file.last_error() } else { a } };
        let mut app = Map::new();
        app.insert("name".into(), info.get("display_name").cloned().unwrap_or(J::Null));
        app.insert("version".into(), info.get("version").cloned().unwrap_or(J::Null));
        app.extend(who());
        let mut rne = self.rne.status();
        let rne_path = s.get("rne_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let ready = credentials::status(&self.paths)["ready"].as_bool().unwrap_or(false);
        rne.insert("configured".into(), json!(!rne_path.is_empty() && ready));
        rne.insert("rne_name".into(), json!(Path::new(&rne_path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
        Ok(json!({
            "app": app,
            "shared": {"dir": s["shared_dir"], "configured": s["shared_configured"], "stale": stale, "error": err},
            "history": {"lots": summary["lots"], "months": summary["months"], "last": summary["last"]},
            "default": {"year": y, "month": m, "fy": fiscal_year_of(y, m)},
            "conditions": {"rev": cs.rev, "updated_at": cs.updated_at, "updated_by": cs.updated_by,
                           "rules": [rule_text(&RULE_NOT_MATERIAL, &cs.rule_not_material), rule_text(&RULE_NOT_HIT, &cs.rule_not_hit)]},
            "overrides": master.overrides()?.len(),
            "rne": rne,
            "calendars": calendars_json(),
        }))
    }

    // ---------- 月の集計（旧 月集計 + ｸﾞﾗﾌ） ----------
    pub fn month(&self, y: i32, m: i32, cal: &str, sel: Sel) -> Result<J> {
        if !is_cal(cal) {
            return Err(user("暦の指定が不正です。"));
        }
        let (rows, cs) = self.rows(cal, &[ym(y, m)])?;
        let names = cs.names();
        if let Sel::Group(g) = sel {
            if !(1..=GROUP_COUNT as i64).contains(&g) {
                return Err(user("グループの指定が不正です。"));
            }
        }
        let mat = A::month_matrix(&rows, &names, cal, y, m);
        let (hits, hits_all) = A::hit_counts(&rows, cal, y, m);
        let det = A::detail_rows(&rows, cal, y, m, sel.opt());
        let shift = A::shift_daily(&det, cal);
        let (tw, tc, tname) = A::selected_total(&mat, &names, sel.opt());
        let dim = charts::days_in_month(y, m);
        let in_month: Vec<&Row> = rows.iter().filter(|r| { let (ry, rm, _) = r.lot.ymd(cal); ry == Some(y) && rm == Some(m) }).collect();
        let unclassified = in_month.iter().filter(|r| r.override_.is_none() && r.auto.is_none()).count();
        let overridden = in_month.iter().filter(|r| r.override_.is_some()).count();
        let sel_label = match sel {
            Sel::All => "全グループ（板形状のみ）".to_string(),
            Sel::Group(g) => {
                let n = &names[g as usize - 1];
                format!("{g} {}", if n.is_empty() { "（名前なし）" } else { n })
            }
        };
        let note = if cal == TAIYO { "太陽暦では直を出しません（旧ツールと同じ）" } else { "" };
        let ch = charts::month_charts(&format!("{tname}　日別"), &tw, &tc, &shift.weight, &shift.count, dim, y, m, cal == GENBA, note);
        let (prev, nxt) = (shift_month(y, m, -1), shift_month(y, m, 1));
        let groups: Vec<J> = mat["groups"].as_array().unwrap().iter().map(|g| {
            let mut o = g.as_object().unwrap().clone();
            let no = g["no"].as_u64().unwrap_or(0) as usize;
            o.insert("hits".into(), json!(hits.get(&no).copied().unwrap_or(0)));
            J::Object(o)
        }).collect();
        Ok(json!({
            "year": y, "month": m, "cal": cal, "cal_label": calendar_label(cal), "days_in_month": dim,
            "sel": sel.json(), "sel_label": sel_label, "prev": [prev.0, prev.1], "next": [nxt.0, nxt.1],
            "groups": groups, "hits_all": hits_all, "day_weight": mat["day_weight"], "day_count": mat["day_count"],
            "weight_total": mat["weight_total"], "count_total": mat["count_total"],
            "lots_in_month": in_month.len(), "unclassified": unclassified, "overridden": overridden,
            "charts": ch, "detail_headers": A::DETAIL_HEADERS,
            "detail": det.iter().map(|r| A::detail_record(r, cal)).collect::<Vec<_>>(),
        }))
    }

    /// 月集計のセル（グループ×日）に入っているロット。grp は "all"・"unclassified"・番号
    pub fn cell_lots(&self, y: i32, m: i32, cal: &str, grp: &str, day: Option<i32>, shift: Option<i32>) -> Result<J> {
        let (rows, cs) = self.rows(cal, &[ym(y, m)])?;
        let names = cs.names();
        let gnum = || grp.trim().parse::<i64>().map_err(|_| AppError::new(Kind::ValueError, format!("invalid literal for int() with base 10: '{grp}'")));
        let mut out = Vec::new();
        for r in rows.iter() {
            let (ry, rm, rd) = r.lot.ymd(cal);
            if (ry, rm) != (Some(y), Some(m)) {
                continue;
            }
            if let Some(d) = day.filter(|d| *d != 0) {
                if rd != Some(d) {
                    continue;
                }
            }
            let fin = r.final_group();
            if grp == "unclassified" {
                if !(r.override_.is_none() && r.auto.is_none()) {
                    continue;
                }
            } else if grp != "all" {
                if fin != gnum()? {
                    continue;
                }
            } else if !((1..=15).contains(&fin) && !names[fin as usize - 1].is_empty()) {
                continue;
            }
            if let Some(s) = shift.filter(|s| *s != 0) {
                if r.lot.shift(cal) != Some(s) {
                    continue;
                }
            }
            out.push(self.lot_brief(r, cal));
        }
        Ok(json!({"count": out.len(), "weight": weight_sum(&out), "lots": out}))
    }

    fn lot_brief(&self, r: &Row, cal: &str) -> J {
        let g = |c: &str| t(r.lot.v.get(c));
        let (_, _, d) = r.lot.ymd(cal);
        json!({"lot": r.lot.lot, "day": opt(d), "shift": opt(r.lot.shift(cal)), "auto": opt(r.auto), "override": opt(r.override_),
               "final": r.final_group(), "o_mat": g(C::O_MAT), "o_tmp": g(C::O_TMP), "t": g(C::O_T), "w": g(C::O_W), "l": g(C::O_L),
               "m_mat": g(C::M_MAT), "unit_w": r.lot.unit_w, "vc": g(C::VC), "shape": g(C::SHAPE), "weight": opt(r.lot.weight),
               "count": opt(r.lot.count)})
    }

    // ---------- 年の集計（旧 年集計） ----------
    pub fn year(&self, fy: i32, cal: &str) -> Result<J> {
        let months: Vec<String> = (0..12).map(|k| { let (y, m) = shift_month(fy, 4, k); ym(y, m) }).collect();
        let (rows, cs) = self.rows(cal, &months)?;
        let mut out = obj(A::year_matrix(&rows, &cs.names(), cal, fy));
        let ch = charts::year_charts(fy, out["months"].as_array().unwrap(), out["groups"].as_array().unwrap());
        out.insert("cal".into(), json!(cal));
        out.insert("cal_label".into(), json!(calendar_label(cal)));
        out.insert("prev".into(), json!(fy - 1));
        out.insert("next".into(), json!(fy + 1));
        out.insert("charts".into(), ch);
        Ok(J::Object(out))
    }

    // ---------- ロット 1 件（判定の経過） ----------
    pub fn lot_detail(&self, lot: &str, cal: &str) -> Result<J> {
        let (master, history) = (self.master(), self.history());
        let Some(rec) = history.lot(lot)? else {
            return Err(user(format!("ロット {lot} は取り込んだ実績にありません。")));
        };
        let cs = master.conditions()?;
        let c = compute_lot(&rec.data);
        let j = classify(&c, &cs, true);
        let old = classify(&c, &cs.vba_compatible(), false);
        let ov = master.overrides()?.get(&c.lot).cloned();
        let names = cs.names();
        let name = |g: Option<usize>| g.map(|g| names[g - 1].clone()).unwrap_or_default();
        let (y, m, d) = c.ymd(cal);
        let fin = match &ov {
            Some(o) if !o.is_empty() => o.get("grp").cloned().unwrap_or(J::Null),
            _ => json!(j.group.unwrap_or(0)),
        };
        let cols = history.columns()?;
        let fields: Vec<J> = cols.iter().filter(|k| rec.data.contains_key(*k)).map(|k| json!({"name": k, "value": t(rec.data.get(k))})).collect();
        Ok(json!({
            "lot": c.lot, "cal": cal, "year": opt(y), "month": opt(m), "day": opt(d), "shift": opt(c.shift(cal)),
            "auto": opt(j.group), "auto_name": name(j.group), "simul": j.simul.clone().unwrap_or_default(),
            "vba_group": opt(old.group), "vba_name": name(old.group),
            "override": ov.map(J::Object).unwrap_or(J::Null), "final": fin,
            "unit_w": c.unit_w, "count": opt(c.count), "weight": opt(c.weight),
            "is_plate": c.is_plate, "basis_main": cs.basis_main, "basis_not": cs.basis_not,
            "rules": [rule_text(&RULE_NOT_MATERIAL, &cs.rule_not_material), rule_text(&RULE_NOT_HIT, &cs.rule_not_hit)],
            "trace": j.trace.map(J::Array).unwrap_or(J::Null), "names": names, "fields": fields,
            "imported": {"import_id": rec.import_id, "updated_at": rec.updated_at},
        }))
    }

    pub fn find_lots(&self, text: &str) -> Result<Vec<String>> {
        let s = text.trim();
        if s.is_empty() { Ok(vec![]) } else { self.history().find_lots(s, 50) }
    }

    // ---------- 振り分け確認（未分類・訂正） ----------
    pub fn review(&self, y: i32, m: i32, cal: &str) -> Result<J> {
        let (rows, cs) = self.rows(cal, &[ym(y, m)])?;
        let names = cs.names();
        let overrides = self.master().overrides()?;
        let (mut un, mut ov) = (Vec::new(), Vec::new());
        for r in rows.iter() {
            let (ry, rm, _) = r.lot.ymd(cal);
            if (ry, rm) != (Some(y), Some(m)) {
                continue;
            }
            if r.override_.is_none() && r.auto.is_none() {
                let mut b = obj(self.lot_brief(r, cal));
                b.insert("reason".into(), json!(reason(&classify(&r.lot, &cs, true).trace.unwrap_or_default())));
                un.push(J::Object(b));
            } else if r.override_.is_some() {
                let mut b = obj(self.lot_brief(r, cal));
                let empty = Override::new();
                let o = overrides.get(&r.lot.lot).unwrap_or(&empty);
                let s = |k: &str| o.get(k).map(py_str).unwrap_or_default();
                b.insert("reason".into(), o.get("reason").cloned().unwrap_or(json!("")));
                b.insert("by".into(), json!(format!("{} {}", s("by_pc"), s("by_user")).trim()));
                b.insert("at".into(), o.get("at").cloned().unwrap_or(json!("")));
                ov.push(J::Object(b));
            }
        }
        Ok(json!({"year": y, "month": m, "cal": cal, "names": names, "unclassified": un, "overridden": ov,
                  "unclassified_weight": weight_sum(&un)}))
    }

    pub fn set_override(&self, lot: &str, grp: Option<i64>, reason: &str, seen: Option<i64>) -> Result<J> {
        if self.history().lot(lot)?.is_none() {
            return Err(user(format!("ロット {lot} は取り込んだ実績にありません。")));
        }
        let res = self.master().set_override(lot, grp, reason, seen)?;
        self.clear_cache();
        let g = grp.map(|g| g.to_string()).unwrap_or_else(|| "外す".into());
        logsetup::info(LOG, format!("手動訂正: {lot} → {g}（{reason}）"));
        Ok(json!({"override": res.map(J::Object).unwrap_or(J::Null)}))
    }

    // ---------- 条件表（旧 設定シート） ----------
    /// その月に、各グループへ自動で入る件数と重量（手動訂正は数えない。条件表の効き目を見るため）
    fn group_counts(&self, cs: &ConditionSet, y: i32, m: i32, cal: &str) -> Result<J> {
        if y == 0 || m == 0 || !is_cal(cal) {
            return Ok(json!({}));
        }
        let (rows, _) = self.rows(cal, &[ym(y, m)])?;
        let mut out: IndexMap<String, (i64, f64)> = IndexMap::new();
        for r in rows.iter() {
            let (ry, rm, _) = r.lot.ymd(cal);
            if (ry, rm) != (Some(y), Some(m)) || !r.lot.is_plate {
                continue;
            }
            let g = classify(&r.lot, cs, false).group.unwrap_or(0);
            let c = out.entry(g.to_string()).or_insert((0, 0.0));
            c.0 += 1;
            c.1 = A::round6(c.1 + r.lot.weight.unwrap_or(0.0));
        }
        Ok(J::Object(out.into_iter().map(|(k, (n, w))| (k, json!({"count": n, "weight": w}))).collect()))
    }

    /// 保存する前の条件表で、ロット 1 件がどのグループに入るか・なぜかを見せる
    pub fn try_lot(&self, payload: &J, lot: &str, cal: &str) -> Result<J> {
        let _ = cal;
        let master = self.master();
        let Some(rec) = self.history().lot(lot.trim())? else {
            return Err(user(format!("ロット {lot} は取り込んだ実績にありません。")));
        };
        let cs = parse_conditions(payload);
        let c = compute_lot(&rec.data);
        let j = classify(&c, &cs, true);
        let now = classify(&c, &master.conditions()?, false);
        let names = cs.names();
        let name = |g: Option<usize>| g.map(|g| names[g - 1].clone()).unwrap_or_else(|| "未分類".into());
        let b = C::basis(if cs.basis_main == "ｵｰﾀﾞｰ" { "ｵｰﾀﾞｰ" } else { "製造" });
        let g = |col: &str| t(c.v.get(col));
        Ok(json!({
            "lot": c.lot, "group": opt(j.group), "name": name(j.group), "now": opt(now.group), "now_name": name(now.group),
            "is_plate": c.is_plate, "trace": j.trace.map(J::Array).unwrap_or(J::Null),
            "values": {"材質": g(b.mat), "板厚": g(b.t), "板幅": g(b.w), "板丈": g(b.l), "単重": c.unit_w, "VC": g(C::VC)},
            "override": master.overrides()?.get(&c.lot).cloned().map(J::Object).unwrap_or(J::Null),
        }))
    }

    pub fn conditions(&self, y: i32, m: i32, cal: &str) -> Result<J> {
        let master = self.master();
        let cs = master.conditions()?;
        let d = default_conditions();
        let equipment: Map<String, J> = equipment_spec().iter().map(|(no, _)| (no.to_string(), d.rows[no - 1].to_json())).collect();
        let fields: Vec<J> = FIELDS.iter().map(|(k, c, lb, kd)| json!({"key": k, "col": c, "label": lb, "kind": kd})).collect();
        let audit: Vec<J> = master.audit(30, Some("conditions"))?.iter().map(audit_brief).collect();
        Ok(json!({"conditions": cs.to_json(), "counts": self.group_counts(&cs, y, m, cal)?, "equipment": equipment, "fields": fields,
                  "rule_not_material": rules_json(&RULE_NOT_MATERIAL), "rule_not_hit": rules_json(&RULE_NOT_HIT),
                  "warnings": blank_warnings(&cs), "audit": audit}))
    }

    /// 保存する前に、表示中の月で振り分けがどう変わるかを見せる
    pub fn preview_conditions(&self, payload: &J, y: i32, m: i32, cal: &str) -> Result<J> {
        let new = parse_conditions(payload);
        let problems = validate(&new);
        if !problems.is_empty() {
            return Ok(json!({"problems": problems, "changes": []}));
        }
        let (rows, cs) = self.rows(cal, &[ym(y, m)])?;
        let (old_names, new_names) = (cs.names(), new.names());
        let mut changes = Vec::new();
        for r in rows.iter() {
            let (ry, rm, _) = r.lot.ymd(cal);
            if (ry, rm) != (Some(y), Some(m)) {
                continue;
            }
            let g2 = classify(&r.lot, &new, false).group;
            if g2 != r.auto {
                changes.push(json!({"lot": r.lot.lot, "before": opt(r.auto), "after": opt(g2),
                    "before_name": r.auto.map(|g| old_names[g - 1].clone()).unwrap_or_else(|| "未分類".into()),
                    "after_name": g2.map(|g| new_names[g - 1].clone()).unwrap_or_else(|| "未分類".into()),
                    "weight": opt(r.lot.weight), "override": opt(r.override_)}));
            }
        }
        Ok(json!({"problems": [], "warnings": blank_warnings(&new), "changes": changes, "year": y, "month": m, "cal": cal,
                  "counts": self.group_counts(&new, y, m, cal)?}))
    }

    // ---------- 条件表の出力（.sqlite3） ----------
    /// 条件表を「条件表の出力先」に .sqlite3 で書く（ほかのツール・Access から読むため）。未設定なら書かない。
    ///
    /// 表「条件表」: 1 行 1 グループ（見る順番の順。名前のあるグループだけ）。空（NULL）は条件なし。
    /// 旧シートの空欄（0 として比べる）は 0 で書く（このツールの判定と同じ意味になるように）。
    /// 表「情報」: 版・保存日時・保存した人・寸法の基準・判定方式・決まり方。
    pub fn export_conditions(&self) -> Result<J> {
        let s = self.conf();
        let folder_text = s.get("conditions_export_dir").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if folder_text.is_empty() {
            return Ok(json!({"written": false, "message": "条件表の出力先が未設定です（パスの設定 ③）。"}));
        }
        let folder = PathBuf::from(&folder_text);
        let cs = self.master().conditions()?;
        let t0 = Instant::now();
        use rusqlite::types::Value as Q;
        let cell = |v: &Value, kind: &str| -> Q {
            match v {
                x if x.is_star() => Q::Null,
                Value::Empty => if kind == "num" { Q::Integer(0) } else { Q::Null },
                Value::Text(s) if s.is_empty() => if kind == "num" { Q::Integer(0) } else { Q::Null },
                Value::Int(i) => Q::Integer(*i),
                Value::Float(f) => Q::Real(*f),
                Value::Bool(b) => Q::Integer(*b as i64),
                other => Q::Text(other.py_str()),
            }
        };
        let mut cols: Vec<String> = ["見る順番", "番号", "グループ名", "VC優先"].iter().map(|s| s.to_string()).collect();
        cols.extend(COND_EXPORT_COLUMNS.iter().map(|c| c.0.to_string()));
        cols.push("除外を使う".into());
        cols.extend(COND_EXPORT_COLUMNS.iter().map(|c| format!("除外_{}", c.0)));
        let mut rows: Vec<Vec<Q>> = Vec::new();
        let mut rank = 0;
        for &no in &cs.order {
            let r = &cs.rows[no - 1];
            if r.name().is_empty() {
                continue;
            }
            rank += 1;
            let use_not = r.get("not_use").is_star();
            let mut line = vec![Q::Integer(rank), Q::Integer(no as i64), Q::Text(r.name()), Q::Integer(r.get("vc").is_star() as i64)];
            line.extend(COND_EXPORT_COLUMNS.iter().map(|(_, k, kd)| cell(r.get(k), kd)));
            line.push(Q::Integer(use_not as i64));
            line.extend(COND_EXPORT_COLUMNS.iter().map(|(_, k, kd)| if use_not { cell(r.get(&format!("not_{k}")), kd) } else { Q::Null }));
            rows.push(line);
        }
        let info: Vec<(&str, String)> = vec![
            ("版", cs.rev.to_string()), ("保存日時", cs.updated_at.clone()), ("保存した人", cs.updated_by.clone()),
            ("寸法の基準", cs.basis_main.clone()), ("除外の寸法の基準", cs.basis_not.clone()),
            ("除外の材質", rule_text(&RULE_NOT_MATERIAL, &cs.rule_not_material)), ("除外に当たったら", rule_text(&RULE_NOT_HIT, &cs.rule_not_hit)),
            ("出力日時", Local::now().format("%Y-%m-%d %H:%M:%S").to_string()), ("出力した PC", py_str(&who()["pc"])),
            ("決まり方", "見る順番の順に見て、最初に当てはまったグループに入る。VC 付きのロットは VC優先=1 のグループに当てはまればそちらを優先。除外を使う=1 のグループは、除外_ の条件に全部当てはまるロットを入れない。空（NULL）は条件なし。MIN・MAX は両端を含む（MINより大・MAX未満は含まない）。材質はカンマ区切り・末尾 * で前方一致。寸法は「寸法の基準」の値、製造材質・単重は製造の値で比べる。".into()),
        ];
        let final_ = folder.join(COND_EXPORT_NAME);
        let write = || -> std::result::Result<(), String> {
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            let tmp = folder.join(format!(".{COND_EXPORT_NAME}.{}.tmp", std::process::id()));
            if tmp.exists() {
                std::fs::remove_file(&tmp).map_err(|e| e.to_string())?;
            }
            {
                let con = Connection::open(&tmp).map_err(|e| e.to_string())?;
                let q = |c: &str| format!("\"{}\"", c.replace('"', "\"\""));
                let mut types = vec!["INTEGER", "INTEGER", "TEXT", "INTEGER"];
                types.extend(COND_EXPORT_COLUMNS.iter().map(|c| if c.2 == "text" { "TEXT" } else { "REAL" }));
                types.push("INTEGER");
                types.extend(COND_EXPORT_COLUMNS.iter().map(|c| if c.2 == "text" { "TEXT" } else { "REAL" }));
                let defs: Vec<String> = cols.iter().zip(&types).map(|(c, t)| format!("{} {t}", q(c))).collect();
                con.execute_batch("BEGIN").map_err(|e| e.to_string())?;
                con.execute(&format!("CREATE TABLE \"条件表\" ({})", defs.join(", ")), []).map_err(|e| e.to_string())?;
                let qs = vec!["?"; cols.len()].join(",");
                for r in &rows {
                    con.execute(&format!("INSERT INTO \"条件表\" VALUES ({qs})"), rusqlite::params_from_iter(r.iter())).map_err(|e| e.to_string())?;
                }
                con.execute("CREATE TABLE \"情報\" (\"項目\" TEXT PRIMARY KEY, \"値\" TEXT)", []).map_err(|e| e.to_string())?;
                for (k, v) in &info {
                    con.execute("INSERT INTO \"情報\" VALUES (?, ?)", [k, &v.as_str()]).map_err(|e| e.to_string())?;
                }
                con.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            }
            replace(&tmp, &final_).map_err(|e| e.to_string())
        };
        if let Err(e) = write() {
            logsetup::warning(LOG, format!("条件表を出力できません（保存は済んでいます）: {}（{e}）", folder.display()));
            return Ok(json!({"written": false, "message": format!("条件表を出力できません: {}（{e}）。ファイルを開いている人がいないか、書き込みの権限を確かめてください。", folder.display())}));
        }
        logsetup::saved("条件表の出力（.sqlite3）", &final_, Some(rows.len() as i64), t0.elapsed().as_secs_f64(), Map::new());
        Ok(json!({"written": true, "path": final_.to_string_lossy(), "rows": rows.len()}))
    }

    pub fn save_conditions(&self, payload: &J) -> Result<J> {
        let cs = parse_conditions(payload);
        let rev = match payload.get("rev") {
            Some(J::Number(n)) => n.as_i64().unwrap_or_else(|| n.as_f64().unwrap_or(0.0) as i64),
            Some(J::String(s)) if !s.is_empty() => s.trim().parse().map_err(|_| AppError::new(Kind::ValueError, format!("invalid literal for int() with base 10: '{s}'")))?,
            Some(J::Bool(b)) => *b as i64,
            _ => 0,
        };
        let note = match payload.get("note") {
            None | Some(J::Null) => String::new(),
            Some(v) => py_str(v),
        };
        let new = match self.master().save_conditions(&cs, rev, &note) {
            Err(e) if e.kind == Kind::ConditionError => return Err(user(e.problems.join("\n"))),
            other => other?,
        };
        self.clear_cache();
        logsetup::info(LOG, format!("条件表を保存しました（rev {}）", new.rev));
        let mut out = obj(self.conditions(0, 0, GENBA)?);
        out.insert("exported".into(), self.export_conditions()?); // 出力先があれば書き直す（書けなくても保存は済んでいる）
        Ok(J::Object(out))
    }

    // ---------- 取り込み ----------
    fn file_arg(path: &str) -> Result<PathBuf> {
        let p = PathBuf::from(path.trim().trim_matches('"'));
        if !p.is_file() {
            return Err(user(format!("ファイルがありません: {}", p.display())));
        }
        Ok(p)
    }

    /// RNEConverter などが作った SQLite（.sqlite3）から取り込む（予備）
    pub fn import_sqlite(&self, path: &str) -> Result<J> {
        let p = Self::file_arg(path)?;
        let t0 = Instant::now();
        let src = S::read_sqlite(&p, &self.paths.cache().join("source"), "")?;
        logsetup::loaded("取り込むファイル（.sqlite3）", &p, Some(src.rows.len() as i64), t0.elapsed().as_secs_f64(), Map::new());
        let res = {
            let _g = self.import_mu.lock().unwrap();
            let meta = ImportMeta {
                kind: "sqlite".into(), source: p.to_string_lossy().to_string(), fingerprint: src.fingerprint.clone(),
                generated_at: src.meta.get("generated_at").cloned().unwrap_or_default(), run_id: src.meta.get("run_id").cloned().unwrap_or_default(),
                note: String::new(),
            };
            self.history().merge(&src.columns, &src.rows, &meta)?
        };
        self.clear_cache();
        logsetup::info(LOG, format!("取り込みました（{}）: {}", p.display(), py_str(&res)));
        Ok(res)
    }

    pub fn import_rows(&self, columns: &[String], rows: &[Raw], kind: &str, source: &str) -> Result<J> {
        let history = self.history();
        let res = {
            let _g = self.import_mu.lock().unwrap();
            let fields = logsetup::fields(&[("kind_of", json!(kind)), ("source", json!(source)), ("rows", json!(rows.len()))]);
            logsetup::timed("蓄積へ取り込み", logsetup::Timed { files: vec![history.file.shared.to_string_lossy().to_string()], fields, ..Default::default() }, |fr| {
                let meta = ImportMeta { kind: kind.into(), source: source.into(), ..Default::default() };
                let res = history.merge(columns, rows, &meta)?;
                for k in ["added", "changed", "same"] {
                    fr.note(k, res[k].clone());
                }
                Ok(res)
            })?
        };
        self.clear_cache();
        logsetup::info(LOG, format!("取り込みました（{kind} {source}）: {}", py_str(&res)));
        Ok(res)
    }

    pub fn import_paste(&self, text: &str) -> Result<J> {
        let t0 = Instant::now();
        let (cols, rows) = S::parse_pasted(text)?;
        logsetup::loaded("貼り付けた表", "Excel から貼付け", Some(rows.len() as i64), t0.elapsed().as_secs_f64(), Map::new());
        self.import_rows(&cols, &rows, "paste", "Excel から貼付け")
    }

    pub fn import_xls(&self, data: &[u8], name: &str) -> Result<J> {
        let t0 = Instant::now();
        let (cols, rows) = S::read_xls_bytes(data, &self.paths.cache().join("upload"))?;
        logsetup::loaded("選んだ xls", name, Some(rows.len() as i64), t0.elapsed().as_secs_f64(), logsetup::fields(&[("bytes", json!(data.len()))]));
        self.import_rows(&cols, &rows, "xls", name)
    }

    /// 旧ブック（.xlsm）から DATA・修正シート A 列（・設定シート）を取り込む
    pub fn import_workbook(&self, path: &str, with_conditions: bool) -> Result<J> {
        let p = Self::file_arg(path)?;
        logsetup::using(&p);
        let t0 = Instant::now();
        let wb = xlsm::Workbook::open(&p)?;
        let (header, rows) = xlsm::read_data_rows(&wb, "DATA")?;
        let overrides = xlsm::read_overrides(&wb, "修正")?;
        let cs = if with_conditions { Some(xlsm::read_conditions(&wb, "設定")?) } else { None };
        drop(wb);
        logsetup::loaded("旧ブックの DATA・修正シート", &p, Some(rows.len() as i64), t0.elapsed().as_secs_f64(),
                         logsetup::fields(&[("overrides", json!(overrides.len())), ("conditions", json!(cs.is_some()))]));
        let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let mut res = obj(self.import_rows(&header, &rows, "xlsm", &name)?);
        let master = self.master();
        res.insert("overrides".into(), json!(master.import_overrides(&overrides, &format!("旧ブック {name} の修正シートから"))?));
        if let Some(mut cs) = cs {
            let cur = master.conditions()?;
            cs.rule_not_material = cur.rule_not_material.clone();
            cs.rule_not_hit = cur.rule_not_hit.clone();
            master.save_conditions(&cs, cur.rev, &format!("旧ブック {name} の設定シートから"))?;
            res.insert("conditions".into(), json!(true));
        }
        self.clear_cache();
        Ok(J::Object(res))
    }

    pub fn history_summary(&self) -> Result<J> {
        self.conf(); // ② を変えた直後でも、いまの置き場所を読む
        let mut out = obj(self.history().summary()?);
        out.insert("leftover".into(), self.local_leftover()?);
        Ok(J::Object(out))
    }

    // ---------- 共有フォルダを決める前に、この PC に貯めた分 ----------
    fn local_dir(&self) -> PathBuf {
        self.paths.base.join("shared") // ② が空欄の時の置き場所（settings.resolved と同じ）
    }

    /// この PC の中の蓄積・手動訂正・条件表を読む（読むだけ）。共有フォルダを決めていない時・何も無い時は None
    fn read_local(&self) -> Result<Option<LocalData>> {
        let s = self.conf();
        let local = self.local_dir();
        let abs = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
        if !s["shared_configured"].as_bool().unwrap_or(false) || abs(Path::new(s["shared_dir"].as_str().unwrap_or(""))) == abs(&local) {
            return Ok(None);
        }
        let (hist, mast) = (local.join("actuals_history.sqlite3"), local.join("actuals_master.sqlite3"));
        let mut out = LocalData { dir: local.to_string_lossy().to_string(), lots: vec![], columns: vec![], overrides: vec![], conditions: None };
        let ro = |p: &Path| -> rusqlite::Result<Connection> {
            let c = Connection::open_with_flags(p, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            c.busy_timeout(Duration::from_secs(5))?;
            Ok(c)
        };
        let read = |out: &mut LocalData| -> Result<()> {
            if hist.is_file() {
                let c = ro(&hist)?;
                out.lots = query_maps(&c, "SELECT lot, data, genba_ym, taiyo_ym, updated_at FROM lots ORDER BY import_id, pos", [])?;
                let mut st = c.prepare("SELECT name FROM columns ORDER BY pos")?;
                out.columns = st.query_map([], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<_>>()?;
            }
            if mast.is_file() {
                let c = ro(&mast)?;
                out.overrides = query_maps(&c, "SELECT * FROM overrides ORDER BY at", [])?;
                let row: Option<String> = rusqlite::OptionalExtension::optional(c.query_row("SELECT data FROM conditions WHERE id = 1", [], |r| r.get(0)))?;
                if let Some(d) = row {
                    let cs = ConditionSet::from_json(&serde_json::from_str(&d)?);
                    if !cs.updated_by.starts_with("初期値") {
                        out.conditions = Some(cs); // この PC で保存した条件表だけ
                    }
                }
            }
            Ok(())
        };
        if let Err(e) = read(&mut out) {
            logsetup::warning(LOG, format!("この PC の中の蓄積を読めません（移せません）: {}（{}）", local.display(), e.message));
            return Ok(None);
        }
        if out.lots.is_empty() && out.overrides.is_empty() && out.conditions.is_none() {
            return Ok(None);
        }
        Ok(Some(out))
    }

    /// 画面に出す: この PC に貯めた分の件数・年月（共有へ移せるもの）
    pub fn local_leftover(&self) -> Result<J> {
        let Some(d) = self.read_local()? else { return Ok(J::Null) };
        let months: BTreeSet<String> = d.lots.iter().filter_map(|r| r.get("genba_ym").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)).collect();
        let shared = if d.lots.is_empty() { Default::default() } else { self.history().all_lots()? };
        let new = d.lots.iter().filter(|r| !shared.contains(r["lot"].as_str().unwrap_or(""))).count();
        Ok(json!({"dir": d.dir, "lots": d.lots.len(), "new_lots": new, "months": months, "overrides": d.overrides.len(),
                  "conditions": d.conditions.is_some(), "conditions_by": d.conditions.as_ref().map(|c| c.updated_by.clone()).unwrap_or_default()}))
    }

    /// この PC に貯めた分を共有フォルダへ移す。共有にある物は上書きしない。移したらこの PC の物は名前を変えて残す
    pub fn move_local_to_shared(&self) -> Result<J> {
        let Some(d) = self.read_local()? else {
            return Err(user("移すものがありません（共有フォルダが未設定か、この PC の中に貯めた分がありません）。"));
        };
        let note = format!("この PC（{}）に貯めた分を移した", py_str(&who()["pc"]));
        let mut res = Map::new();
        {
            let _g = self.import_mu.lock().unwrap();
            res.insert("lots".into(), json!({"rows": 0, "added": 0, "kept": 0, "months": []}));
            if !d.lots.is_empty() {
                res.insert("lots".into(), self.history().absorb(&d.lots, &d.columns, &d.dir)?);
            }
            res.extend(obj(self.master().absorb(&d.overrides, d.conditions.as_ref(), &note)?));
        }
        let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
        let mut kept = Vec::new();
        for name in ["actuals_history.sqlite3", "actuals_master.sqlite3"] {
            let p = Path::new(&d.dir).join(name);
            if p.is_file() {
                let stem = p.file_stem().unwrap().to_string_lossy().to_string();
                let dst = p.with_file_name(format!("{stem}_移した_{stamp}.sqlite3"));
                match replace(&p, &dst) {
                    Ok(()) => kept.push(dst.to_string_lossy().to_string()),
                    Err(e) => logsetup::warning(LOG, format!("移した後に名前を変えられません（次回もう一度出ますが、二重には入りません）: {}（{e}）", p.display())),
                }
            }
        }
        res.insert("kept_as".into(), json!(kept));
        self.clear_cache();
        let res = J::Object(res);
        logsetup::info(LOG, format!("この PC に貯めた分を共有へ移しました: {}", py_str(&res)));
        Ok(res)
    }

    // ---------- データ更新（SymNavi） ----------
    /// SymNavi で RNE を実行して当月の倉入実績を取り出し、共有の蓄積に取り込む（旧 VBA のデータ作成）
    pub fn run_update(self: &Arc<Self>) -> Result<J> {
        let s = self.conf();
        let (cred, _) = credentials::load(&self.paths);
        let sv = |k: &str| s.get(k).map(super::settings::value_text).unwrap_or_default();
        let exe = sv("symnavi_exe");
        if exe.is_empty() || !Path::new(&exe).is_file() {
            // 設定は全 PC 共通。SymNavi の無い PC では、ここで止める（集計を見るのには要らない）
            let what = if exe.is_empty() { "SymNavi.exe 未設定".to_string() } else { exe.clone() };
            return Err(user(format!("この PC には SymNavi が入っていないため、データ更新できません（{what} がありません）。SymNavi の入っている PC で「データ更新」してください。取り込んだ実績は共有フォルダから全 PC で見られます。")));
        }
        let mut problems = Vec::new();
        let rne_text = sv("rne_path");
        let rne = PathBuf::from(&rne_text);
        if rne_text.is_empty() || !rne.is_file() {
            problems.push(format!("RNE ファイルが見つかりません: {}", if rne_text.is_empty() { "（未設定）" } else { &rne_text }));
        }
        if cred.id.is_empty() || cred.pass.is_empty() {
            problems.push("SymNavi の ID・パスワードが未登録です".to_string());
        }
        if !problems.is_empty() {
            return Err(user(format!("データ更新できません。「パスの設定」を確認してください: {}", problems.join("／"))));
        }
        let work = { let w = sv("work_dir"); if w.is_empty() { self.paths.base.join("work") } else { PathBuf::from(w) } };
        let server = { let v = sv("symnavi_server"); if v.is_empty() { "NlmFaNgyNavd".to_string() } else { v } };
        let num = |k: &str, d: i64| s.get(k).and_then(|v| v.as_f64()).filter(|x| *x != 0.0).map(|x| x as i64).unwrap_or(d);
        let opts = super::symnavi::ExtractOptions {
            rne: rne.clone(), work: work.clone(), exe, server, cred, startup_wait_sec: num("startup_wait_sec", 20),
            result_wait_sec: num("result_wait_sec", 120), cscript_path: sv("cscript_path"),
        };
        let me = self.clone();
        let extract = self.extract.lock().unwrap().clone();
        let job: super::runner::Job = Box::new(move |report| {
            let rne_name = opts.rne.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let files = vec![opts.rne.to_string_lossy().to_string(), opts.exe.clone(), opts.work.to_string_lossy().to_string()];
            let fields = logsetup::fields(&[("rne", json!(rne_name)), ("server", json!(opts.server))]);
            let me2 = me.clone();
            let cancelled = move |_: &AppError| me2.rne.cancelled();
            let got = logsetup::timed("SymNavi で RNE を実行して取り出す", logsetup::Timed { files, fields, expected: Some(&cancelled), ..Default::default() }, |fr| {
                let got = match &extract {
                    Some(f) => f(&opts, report.clone())?,
                    None => super::symnavi::extract_rows(&opts, report.clone())?,
                };
                fr.note("rows", json!(got.1.len()));
                Ok(got)
            })?;
            // 中断（画面の「中断」・--stop --force）された後は、取り出した物を取り込まない（途中の物を次の集計に混ぜない）
            if me.rne.cancelled() {
                return Err(AppError::internal("Cancelled", "データ更新を中断しました。取り出した物は取り込んでいません。"));
            }
            report(Some(0.95), &format!("取り込んでいます（{} 行）", crate::core::pyfmt::int_comma(got.1.len() as i64)));
            let res = me.import_rows(&got.0, &got.1, "symnavi", &rne_name)?;
            report(Some(1.0), &format!("{} 件を取り込みました（追加 {}・更新 {}）", crate::core::pyfmt::int_comma(res["rows"].as_i64().unwrap_or(0)), res["added"], res["changed"]));
            Ok(obj(res))
        });
        self.rne.start(job).map_err(|e| user(e.message))?;
        Ok(J::Object(self.rne.status()))
    }

    pub fn cancel_update(&self) -> J {
        json!({"cancelled": self.rne.cancel()})
    }

    // ---------- 書き出し ----------
    pub fn export(&self, kind: &str, y: i32, m: i32, cal: &str, sel: Sel, fy: i32) -> Result<J> {
        let s = self.conf();
        let folder = PathBuf::from(s["export_dir"].as_str().unwrap_or(""));
        let label = if is_cal(cal) { calendar_label(cal) } else { "" };
        let path = match kind {
            "month" => {
                let v = self.month(y, m, cal, Sel::All)?;
                let mut header: Vec<String> = ["No", "グループ", "区分", "月計"].iter().map(|s| s.to_string()).collect();
                header.extend((1..=31).map(|d| format!("{d}日")));
                let mut lines: Vec<Vec<J>> = Vec::new();
                let cat = |a: Vec<J>, b: &J| -> Vec<J> { let mut a = a; a.extend(b.as_array().cloned().unwrap_or_default()); a };
                for g in v["groups"].as_array().unwrap() {
                    if g["named"].as_bool() != Some(true) {
                        continue;
                    }
                    lines.push(cat(vec![g["no"].clone(), g["name"].clone(), json!("重量(kg)"), g["weight_total"].clone()], &g["weight"]));
                    lines.push(cat(vec![g["no"].clone(), g["name"].clone(), json!("枚数(枚)"), g["count_total"].clone()], &g["count"]));
                }
                lines.push(cat(vec![json!(""), json!("総計"), json!("重量(kg)"), v["weight_total"].clone()], &v["day_weight"]));
                lines.push(cat(vec![json!(""), json!("総計"), json!("枚数(枚)"), v["count_total"].clone()], &v["day_count"]));
                export::write_csv(&folder, &format!("月集計_{label}_{y}-{m:02}"), &header, &lines, "CSV（月の集計）")?
            }
            "detail" => {
                let v = self.month(y, m, cal, sel)?;
                let header: Vec<String> = A::DETAIL_HEADERS.iter().map(|s| s.to_string()).collect();
                let lines: Vec<Vec<J>> = v["detail"].as_array().unwrap().iter().map(|r| r.as_array().unwrap().clone()).collect();
                export::write_csv(&folder, &format!("明細_{label}_{y}-{m:02}_{}", v["sel_label"].as_str().unwrap()), &header, &lines, "CSV（明細）")?
            }
            "year" => {
                let v = self.year(fy, cal)?;
                let gn: Vec<String> = v["groups"].as_array().unwrap().iter().map(|g| py_str(&g["name"])).collect();
                let mut header = vec!["日付".to_string(), "重量総計".to_string()];
                header.extend(gn.iter().map(|n| format!("重量_{n}")));
                header.push("枚数総計".into());
                header.extend(gn.iter().map(|n| format!("枚数_{n}")));
                let lines: Vec<Vec<J>> = v["days"].as_array().unwrap().iter().map(|d| {
                    let mut l = vec![d["date"].clone(), d["weight_total"].clone()];
                    l.extend(d["weight"].as_array().cloned().unwrap_or_default());
                    l.push(d["count_total"].clone());
                    l.extend(d["count"].as_array().cloned().unwrap_or_default());
                    l
                }).collect();
                export::write_csv(&folder, &format!("年集計_{label}_{fy}年度"), &header, &lines, "CSV（年の集計）")?
            }
            _ => return Err(user("書き出す種類が不正です。")),
        };
        logsetup::info(LOG, format!("CSV を書き出しました: {}", path.display()));
        Ok(json!({"path": path.to_string_lossy(), "folder": folder.to_string_lossy()}))
    }

    pub fn open_export_folder(&self) -> Result<J> {
        let folder = PathBuf::from(self.conf()["export_dir"].as_str().unwrap_or(""));
        std::fs::create_dir_all(&folder)?;
        Ok(json!({"opened": export::open_folder(&folder), "folder": folder.to_string_lossy()}))
    }
}

struct LocalData {
    dir: String,
    lots: Vec<Map<String, J>>,
    columns: Vec<String>,
    overrides: Vec<Override>,
    conditions: Option<ConditionSet>,
}

/// Python の round(sum(x["weight"] or 0 for x in items), 6)。全部が空か 0 なら整数の 0（Python の sum は 0 から始まる）
fn weight_sum(items: &[J]) -> J {
    let ws: Vec<f64> = items.iter().filter_map(|x| x["weight"].as_f64()).filter(|w| *w != 0.0).collect();
    if ws.is_empty() {
        return json!(0);
    }
    json!(A::round6(ws.iter().fold(0.0, |a, b| a + b)))
}

/// 画面から来た条件表を、セルの種類に合わせて読み直す
pub fn parse_conditions(payload: &J) -> ConditionSet {
    let mut p = payload.as_object().cloned().unwrap_or_default();
    let rows: Vec<J> = payload.get("rows").and_then(|r| r.as_array()).cloned().unwrap_or_default().iter().map(|r| {
        J::Object(FIELDS.iter().map(|(k, _, _, kind)| (k.to_string(), parse_cell(kind, r.get(*k).unwrap_or(&J::Null)).to_json())).collect())
    }).collect();
    p.insert("rows".into(), J::Array(rows));
    ConditionSet::from_json(&J::Object(p))
}

pub fn audit_brief(a: &Map<String, J>) -> J {
    let s = |k: &str| a.get(k).filter(|v| !v.is_null()).map(py_str).unwrap_or_default();
    let note = match a.get("note") {
        None | Some(J::Null) => json!(""),
        Some(J::String(x)) if x.is_empty() => json!(""),
        Some(v) => v.clone(),
    };
    json!({"at": a.get("at").cloned().unwrap_or(J::Null), "by": format!("{} {}", s("by_pc"), s("by_user")).trim(),
           "target": a.get("target").cloned().unwrap_or(J::Null), "note": note})
}

/// 未分類の理由を短く。NOT で外れた行と、1 項目だけ外れた行を挙げる
pub fn reason(trace: &[J]) -> String {
    let mut parts = Vec::new();
    let truthy = |v: &J| match v {
        J::Null => false,
        J::Bool(b) => *b,
        J::Number(n) => n.as_f64() != Some(0.0),
        J::String(s) => !s.is_empty(),
        J::Array(a) => !a.is_empty(),
        J::Object(o) => !o.is_empty(),
    };
    for st in trace {
        if truthy(&st["not_hit"]) {
            parts.push(format!("{}行目 {} の NOT 条件", py_str(&st["row"]), py_str(&st["name"])));
        }
    }
    let mut near = Vec::new();
    for st in trace {
        let main = &st["main"];
        if !truthy(main) || !truthy(&st["name"]) {
            continue;
        }
        let bad: Vec<&J> = main.as_array().map(|a| a.iter().filter(|x| !truthy(&x["ok"])).map(|x| &x["field"]).collect()).unwrap_or_default();
        if bad.len() == 1 {
            near.push(format!("{}行目 {} は{}で外れ", py_str(&st["row"]), py_str(&st["name"]), py_str(bad[0])));
        }
    }
    if trace.last().map(|l| l["result"] == json!("板ではないため対象外")).unwrap_or(false) {
        return "板ではない（形状 30 で板丈 0）".into();
    }
    let mut all = parts;
    all.extend(near.into_iter().take(3));
    let text = all.join("、");
    if text.is_empty() { "どの行の条件にも当たらない".into() } else { text }
}
