//! 共有フォルダ上の SQLite を、複数の PC から安全に読み書きする（Python 版 sharedfile.py の移植。同じロックの形）。
//!
//! 書く   1. 共有フォルダに <名前>.lock を作る（新規作成のみ。取れなければ最大 lock_wait 秒待つ）
//!        2. 共有のファイルを手元に写し、手元で 1 トランザクションで直す
//!        3. 手元のファイルを共有に一時名で置き、差し替える（原子的）
//!        4. 日ごとの控えを backup/ に残し、ロックを消す
//! 読む   共有のファイルが変わっていれば（大きさ・更新時刻）手元に写し、手元の写しを読み取り専用で開いてすぐ閉じる。
//!        共有に届かない時は、手元にある最後の写しを読む（画面に「控えを表示中」と出す）
//! Python 版と同じ .lock の中身（{"user","pc","pid","at"}）なので、移行の途中で Python 版と並んでも互いに待つ。
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::Local;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map, Value as J};

use super::error::{AppError, Kind, Result};
use super::logsetup;
use super::pyjson;

const LOG: &str = "actuals.shared";

#[derive(Debug)]
pub struct TimedOut;

/// 共有フォルダの応答が止まっても画面を止めない（別スレッドで試し、時間を過ぎたら諦める）
pub fn within<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static, timeout: Duration) -> std::result::Result<T, TimedOut> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(timeout).map_err(|_| TimedOut)
}

pub fn who() -> Map<String, J> {
    let mut m = Map::new();
    m.insert("user".into(), json!(who_user()));
    m.insert("pc".into(), json!(logsetup::raw_pc_name()));
    m
}

/// 共有の記録に残す人の名前（Python 版 sharedfile.who と同じ: USERNAME、無ければ USER、無ければ空）
pub fn who_user() -> String {
    ["USERNAME", "USER"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).unwrap_or_default()
}

pub fn who_pc() -> String {
    logsetup::raw_pc_name()
}

pub fn now_text() -> String {
    Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

pub fn err_name(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::NotFound => "FileNotFoundError",
        std::io::ErrorKind::PermissionDenied => "PermissionError",
        std::io::ErrorKind::AlreadyExists => "FileExistsError",
        _ => "OSError",
    }
}

/// Python の st_mtime_ns
pub fn mtime_ns(m: &std::fs::Metadata) -> i128 {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as i128).unwrap_or(0)
}

pub type Schema = fn(&Connection) -> Result<()>;

struct State {
    last_error: String,
    stale: bool,
}

pub struct SharedFile {
    pub shared: PathBuf,
    pub cache_dir: PathBuf,
    pub copy_path: PathBuf,
    fp_path: PathBuf,
    schema: Schema,
    pub lock_wait: f64,
    pub lock_stale_sec: f64,
    pub net_timeout: f64,
    pub keep_backups: usize,
    mu: Mutex<()>,
    st: Mutex<State>,
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn stem_of(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn suffix_of(p: &Path) -> String {
    p.extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default()
}

/// os.replace（Windows でも上書きで差し替える）
pub fn replace(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)
}

impl SharedFile {
    pub fn new(shared: PathBuf, cache_dir: PathBuf, schema: Schema, lock_wait: f64) -> SharedFile {
        let _ = std::fs::create_dir_all(&cache_dir);
        let n = name_of(&shared);
        SharedFile {
            copy_path: cache_dir.join(&n),
            fp_path: cache_dir.join(format!("{n}.json")),
            shared,
            cache_dir,
            schema,
            lock_wait,
            lock_stale_sec: 180.0,
            net_timeout: 8.0,
            keep_backups: 14,
            mu: Mutex::new(()),
            st: Mutex::new(State { last_error: String::new(), stale: false }),
        }
    }

    pub fn stale(&self) -> bool {
        self.st.lock().unwrap().stale
    }

    pub fn last_error(&self) -> String {
        self.st.lock().unwrap().last_error.clone()
    }

    fn net(&self) -> Duration {
        Duration::from_secs_f64(self.net_timeout)
    }

    fn parent(&self) -> PathBuf {
        self.shared.parent().map(|p| p.to_path_buf()).unwrap_or_default()
    }

    // ---------- 読む ----------
    fn fingerprint_raw(&self) -> Result<Option<(u64, u128)>> {
        let p = self.shared.clone();
        match within(move || std::fs::metadata(p), self.net()) {
            Ok(Ok(m)) => {
                let ns = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
                Ok(Some((m.len(), ns)))
            }
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Ok(Err(e)) => Err(AppError::new(Kind::SharedUnreachable, format!("共有フォルダに届きません: {}（{}）", self.parent().display(), err_name(&e)))),
            Err(_) => Err(AppError::new(Kind::SharedUnreachable, format!("共有フォルダに届きません: {}（_TimedOut）", self.parent().display()))),
        }
    }

    fn cached_fp(&self) -> Option<Vec<J>> {
        let s = std::fs::read_to_string(&self.fp_path).ok()?;
        let v: J = serde_json::from_str(&s).ok()?;
        v.get("fp")?.as_array().cloned()
    }

    fn write_fp(&self, fp: (u64, u128)) {
        let v = json!({"fp": [fp.0, fp.1 as u64], "at": now_text()});
        let _ = std::fs::write(&self.fp_path, pyjson::dumps_plain(&v));
    }

    /// 共有のファイルが変わっていれば手元に写す。写したら true
    pub fn refresh(&self) -> bool {
        let _g = self.mu.lock().unwrap();
        let fp = match self.fingerprint_raw() {
            Err(e) => {
                let mut st = self.st.lock().unwrap();
                st.stale = true;
                st.last_error = e.message;
                return false;
            }
            Ok(f) => f,
        };
        {
            let mut st = self.st.lock().unwrap();
            st.stale = false;
            st.last_error.clear();
        }
        let Some(fp) = fp else { return false };
        if self.copy_path.exists() {
            if let Some(c) = self.cached_fp() {
                if c.len() == 2 && c[0].as_u64() == Some(fp.0) && c[1].as_u64() == Some(fp.1 as u64) {
                    return false;
                }
            }
        }
        let tmp = self.copy_path.with_extension("copying");
        let t0 = Instant::now();
        let (src, dst) = (self.shared.clone(), tmp.clone());
        let r = match within(move || std::fs::copy(src, dst), self.net().max(Duration::from_secs(30))) {
            Ok(Ok(_)) => replace(&tmp, &self.copy_path).map_err(|e| e.to_string()),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("時間切れ".to_string()),
        };
        if let Err(e) = r {
            let mut st = self.st.lock().unwrap();
            st.stale = true;
            st.last_error = format!("共有のファイルを写せません: {e}");
            logsetup::warning(LOG, format!("共有のファイルを写せません（手元の控えで続けます）: {}（{e}）", self.shared.display()));
            return false;
        }
        logsetup::loaded("共有のファイルを手元に写す（ほかの PC の保存を反映）", &self.shared, None, t0.elapsed().as_secs_f64(),
                         logsetup::fields(&[("bytes", json!(fp.0))]));
        self.write_fp(fp);
        true
    }

    /// 手元の写しの指紋（画面の再集計・キャッシュの鍵）
    pub fn fingerprint(&self) -> String {
        match self.cached_fp() {
            Some(fp) if !fp.is_empty() => fp.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("-"),
            _ => "none".into(),
        }
    }

    /// 手元の写しを読み取り専用で開く。まだ一度も作られていなければ None
    pub fn read<T>(&self, f: impl FnOnce(Option<&Connection>) -> Result<T>) -> Result<T> {
        logsetup::using(&self.shared);
        self.refresh();
        if !self.copy_path.exists() {
            return f(None);
        }
        let conn = Connection::open_with_flags(&self.copy_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        f(Some(&conn))
    }

    // ---------- 書く ----------
    pub fn lock_path(&self) -> PathBuf {
        self.shared.with_extension("lock")
    }

    fn acquire(&self) -> Result<()> {
        let t0 = Instant::now();
        let mut me = who();
        me.insert("pid".into(), json!(std::process::id()));
        me.insert("at".into(), json!(now_text()));
        let me = pyjson::dumps_plain(&J::Object(me));
        loop {
            let lp = self.lock_path();
            let body = me.clone();
            let r = within(move || {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&lp)?;
                f.write_all(body.as_bytes())
            }, self.net());
            match r {
                Ok(Ok(())) => return Ok(()),
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let lp = self.lock_path();
                    let (age, holder) = match (std::fs::metadata(&lp).and_then(|m| m.modified()), std::fs::read_to_string(&lp)) {
                        (Ok(t), Ok(h)) => (t.elapsed().map(|d| d.as_secs_f64()).unwrap_or(0.0), h),
                        _ => (0.0, String::new()),
                    };
                    if age > self.lock_stale_sec {
                        logsetup::warning(LOG, format!("古いロックを外します（{} 秒前）: {} {holder}", age as i64, lp.display()));
                        let _ = std::fs::remove_file(&lp);
                        continue;
                    }
                    if t0.elapsed().as_secs_f64() > self.lock_wait {
                        let who_ = serde_json::from_str::<J>(&holder)
                            .ok()
                            .map(|h| format!("（{} {} が {} から）", h["pc"].as_str().unwrap_or(""), h["user"].as_str().unwrap_or(""), h["at"].as_str().unwrap_or("")))
                            .unwrap_or_default();
                        return Err(AppError::new(Kind::SharedBusy, format!("別の PC が保存中です{who_}。少し待ってからもう一度押してください。")));
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
                Ok(Err(e)) => {
                    return Err(AppError::new(Kind::SharedUnreachable, format!("共有フォルダに書けません: {}（{e}）", self.parent().display())))
                }
                Err(_) => return Err(AppError::new(Kind::SharedUnreachable, format!("共有フォルダに書けません: {}（）", self.parent().display()))),
            }
        }
    }

    fn release(&self) {
        if let Err(e) = std::fs::remove_file(self.lock_path()) {
            logsetup::warning(LOG, format!("ロックを消せません: {} ({e})", self.lock_path().display()));
        }
    }

    /// ロックを取り、手元で直してから共有を差し替える。mutate は 1 トランザクションの中で呼ばれる
    pub fn write<T>(&self, what: &str, count: impl FnOnce(&T) -> Option<i64>, mutate: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let t0 = Instant::now();
        logsetup::using(&self.shared);
        let parent = self.parent();
        match within(move || std::fs::create_dir_all(parent), self.net()) {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(AppError::new(Kind::SharedUnreachable, format!("共有フォルダに届きません: {}（{e}）", self.parent().display()))),
            Err(_) => return Err(AppError::new(Kind::SharedUnreachable, format!("共有フォルダに届きません: {}（）", self.parent().display()))),
        }
        let _g = self.mu.lock().unwrap();
        self.acquire()?;
        let out = (|| -> Result<T> {
            let work = self.cache_dir.join(format!("{}.work.sqlite3", stem_of(&self.shared)));
            if work.exists() {
                std::fs::remove_file(&work)?;
            }
            let sp = self.shared.clone();
            let exists = within(move || sp.exists(), self.net()).unwrap_or(false);
            if exists {
                let (a, b) = (self.shared.clone(), work.clone());
                match within(move || std::fs::copy(a, b), self.net().max(Duration::from_secs(30))) {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => return Err(e.into()),
                    Err(_) => return Err(AppError::new(Kind::SharedUnreachable, format!("共有のファイルを写せません: {}", self.shared.display()))),
                }
            }
            let result = {
                let conn = Connection::open(&work)?;
                conn.busy_timeout(Duration::from_secs(10))?;
                conn.query_row("PRAGMA journal_mode=DELETE", [], |_| Ok(()))?;
                conn.execute_batch("BEGIN IMMEDIATE")?;
                let r = (|| -> Result<T> {
                    (self.schema)(&conn)?;
                    let res = mutate(&conn)?;
                    conn.execute_batch("COMMIT")?;
                    let ok: String = conn.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
                    if ok != "ok" {
                        return Err(AppError::internal("RuntimeError", format!("保存前の点検で異常が見つかりました: {ok}")));
                    }
                    Ok(res)
                })();
                if r.is_err() {
                    let _ = conn.execute_batch("ROLLBACK");
                }
                r?
            };
            self.backup();
            self.publish(&work)?;
            replace(&work, &self.copy_path)?;
            if let Ok(Some(fp)) = self.fingerprint_raw() {
                self.write_fp(fp);
            }
            let n = count(&result);
            let label = if what.is_empty() { name_of(&self.shared) } else { what.to_string() };
            logsetup::saved(&label, &self.shared, n, t0.elapsed().as_secs_f64(), Map::new());
            Ok(result)
        })();
        self.release();
        out
    }

    fn publish(&self, work: &Path) -> Result<()> {
        let tmp = self.shared.with_file_name(format!(".{}.{}.tmp", name_of(&self.shared), std::process::id()));
        let (a, b) = (work.to_path_buf(), tmp.clone());
        match within(move || std::fs::copy(a, b), self.net().max(Duration::from_secs(60))) {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e.into()),
            Err(_) => return Err(AppError::new(Kind::SharedUnreachable, format!("共有に置けません（時間切れ）: {}", self.shared.display()))),
        }
        let mut last = String::new();
        for i in 0..10 {
            match replace(&tmp, &self.shared) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    // 読んでいる PC が一瞬開いている（Windows）
                    last = e.to_string();
                    std::thread::sleep(Duration::from_millis(300 * (i + 1)));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e.into());
                }
            }
        }
        let _ = std::fs::remove_file(&tmp);
        Err(AppError::new(Kind::SharedUnreachable, format!("共有のファイルを差し替えられません（別の PC が開いたままの可能性）: {last}")))
    }

    /// その日の最初の保存の前に、共有のファイルを backup/ に控える（14 日分）
    fn backup(&self) {
        let r = (|| -> std::io::Result<()> {
            if !self.shared.exists() {
                return Ok(());
            }
            let bdir = self.parent().join("backup");
            if !bdir.is_dir() {
                std::fs::create_dir(&bdir)?;
            }
            let (stem, suf) = (stem_of(&self.shared), suffix_of(&self.shared));
            let dst = bdir.join(format!("{stem}_{}{suf}", Local::now().format("%Y%m%d")));
            if !dst.exists() {
                let t0 = Instant::now();
                std::fs::copy(&self.shared, &dst)?;
                logsetup::saved("その日最初の控え", &dst, None, t0.elapsed().as_secs_f64(), Map::new());
            }
            let pat = bdir.join(format!("{}_*{}", glob::Pattern::escape(&stem), glob::Pattern::escape(&suf)));
            let mut olds: Vec<PathBuf> = glob::glob(&pat.to_string_lossy()).map(|g| g.flatten().collect()).unwrap_or_default();
            olds.sort();
            if olds.len() > self.keep_backups {
                for p in &olds[..olds.len() - self.keep_backups] {
                    std::fs::remove_file(p)?;
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            logsetup::warning(LOG, format!("控えを作れません（保存は続けます）: {e}"));
        }
    }
}
