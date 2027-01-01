//! 設定とデータの置き場所（Python 版 settings.py の移植。同じファイルを同じ形で読み書きする）。
//!
//! データの場所  %USERPROFILE%\ActualsDashboard（環境変数 ACTUALS_DASHBOARD_HOME で変更可）
//!               config / runtime（ロック・サーバー情報）/ logs / cache（共有の写し）/ export
//! 設定          ツールのフォルダの config\settings.json 1 つ（全員で同じツールを開くので全 PC 共通）
//! ツールのフォルダ  exe の置き場所（config\app.json がある所。開発中は上へたどって探す。ACTUALS_APP_ROOT で替えられる）
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Map, Value as J};
use sha1::{Digest, Sha1};

use super::error::{AppError, Kind, Result};
use super::pyjson;

pub const APP_ID: &str = "actuals-dashboard";
pub const DISPLAY_NAME: &str = "倉入実績集計";

fn looks_like_root(p: &Path) -> bool {
    p.join("config").join("app.json").is_file()
}

/// ツールのフォルダ（Python 版の APP_ROOT = start_app.py のある所）
pub fn app_root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        if let Ok(env) = std::env::var("ACTUALS_APP_ROOT") {
            if !env.trim().is_empty() {
                return PathBuf::from(env.trim());
            }
        }
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
        if let Some(d) = &exe_dir {
            // exe はツールのフォルダの直下に置く。開発中（target\release）は上へたどる
            for a in d.ancestors() {
                if looks_like_root(a) {
                    return a.to_path_buf();
                }
            }
        }
        // 試験（cargo test）: リポジトリの根
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        for a in manifest.ancestors() {
            if looks_like_root(a) {
                return a.to_path_buf();
            }
        }
        exe_dir.unwrap_or_else(|| PathBuf::from("."))
    })
    .clone()
}

/// config/app.json の中身。版は Cargo.toml の番号（app.json に前の版の番号が残っていても、exe の番号を使う）
pub fn app_info() -> J {
    let p = app_root().join("config").join("app.json");
    let mut v = std::fs::read_to_string(p)
        .ok()
        .and_then(|s| serde_json::from_str::<J>(s.trim_start_matches('\u{feff}')).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({"app_id": APP_ID, "display_name": DISPLAY_NAME}));
    v["version"] = json!(env!("CARGO_PKG_VERSION"));
    v
}

pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub base: PathBuf,
}

impl Paths {
    pub fn new(base: impl Into<PathBuf>) -> Paths {
        Paths { base: base.into() }
    }

    pub fn default_paths() -> Paths {
        let base = match std::env::var("ACTUALS_DASHBOARD_HOME") {
            Ok(e) if !e.is_empty() => PathBuf::from(e),
            _ => home_dir().join("ActualsDashboard"),
        };
        let p = Paths { base };
        for d in [p.config(), p.runtime(), p.logs(), p.cache(), p.export()] {
            let _ = std::fs::create_dir_all(d);
        }
        p
    }

    /// この PC のデータの場所の config（前の版の PC ごとの設定・ログインが残っている所。いまは書かない）
    pub fn config(&self) -> PathBuf {
        self.base.join("config")
    }

    /// 設定とログインの置き場所: ツールのフォルダの config（ACTUALS_TOOL_CONFIG で替えられる。"{DATA}" はデータの場所）
    pub fn tool_config(&self) -> PathBuf {
        match std::env::var("ACTUALS_TOOL_CONFIG") {
            Ok(e) if !e.trim().is_empty() => PathBuf::from(e.trim().replace("{DATA}", &self.base.to_string_lossy())),
            _ => app_root().join("config"),
        }
    }

    pub fn runtime(&self) -> PathBuf {
        self.base.join("runtime")
    }
    pub fn logs(&self) -> PathBuf {
        self.base.join("logs")
    }
    pub fn cache(&self) -> PathBuf {
        self.base.join("cache")
    }
    pub fn export(&self) -> PathBuf {
        self.base.join("export")
    }
}

/// 画面から変えられる項目の段
pub const GROUPS: [(&str, &str); 4] = [
    ("extract", "① データ更新（SymNavi で RNE を実行して、当月の倉入実績を取り出す）"),
    ("store", "② 集計データの置き場所"),
    ("output", "③ 書き出しとログ"),
    ("advanced", "詳しい設定（ふつうは変えない）"),
];

/// (キー, 段, 見出し, 何に使うか, 種類)。種類: dir / file:<拡張子> / text / number
pub const EDITABLE: [(&str, &str, &str, &str, &str); 11] = [
    ("rne_path", "extract", "RNE ファイル",
     "SymNavi に渡す問い合わせのファイル。旧ブックと同じフォルダにあった「梱包実績(当月_倉入れ日付順).RNE」を選ぶ。「データ更新」を押すと、この RNE で当月の倉入実績を取り出し、そのまま取り込む。", "file:.rne"),
    ("symnavi_exe", "extract", "SymNavi.exe", "SymNavi 本体の場所。旧ツールと同じ C:\\NAVICL\\bin\\SymNavi.exe が既定。", "file:.exe"),
    ("symnavi_server", "extract", "SymNavi のサーバー名", "旧ツールと同じ NlmFaNgyNavd が既定。", "text"),
    ("shared_dir", "store", "共有フォルダ",
     "取り込んだ倉入実績（月ごとに蓄積）・グループの条件表・手動訂正を置く。全 PC で同じ場所にすると、全員が同じ集計を見る（どの PC で「データ更新」しても全員に反映）。空欄ならこの PC の中だけに保存（試用）。", "dir"),
    ("conditions_export_dir", "output", "条件表の出力先",
     "条件表（グループの条件・見る順番）を actualsdashboard_条件表.sqlite3 として書き出すフォルダ。条件表を保存するたびに書き直す（条件表の画面の「出力」でも書ける）。ほかのツールや Access から読むためのもので、このツールはここを読まない。空欄なら出力しない。", "dir"),
    ("export_dir", "output", "CSV の書き出し先", "月の集計・明細・年の集計の「CSV に」ボタンで書くフォルダ。", "dir"),
    ("log_dir", "output", "ログの出力パス",
     "ログ（動きの記録）を書く場所。困った時に原因を追うために使う。この下に actualsdashboard フォルダを作って書く（出力パスの直下には置かない）。共有フォルダ（例 \\\\サーバー\\共有\\logs）にすると全 PC の分を 1 か所で見られる（名前に PC 名が入るので混ざらない）。空欄ならこの PC の logs。届かない時もこの PC の logs に書き、止まらない。保存するとすぐ切り替わる（再起動は不要）。", "dir"),
    ("work_dir", "advanced", "作業フォルダ",
     "SymNavi に結果を一時的に保存させる場所（取り込んだら消す）。%LOCALAPPDATA% の中は不可（Microsoft Store 版の Python だと SymNavi から見えない）。", "dir"),
    ("startup_wait_sec", "advanced", "SymNavi の起動を待つ秒数", "既定 20 秒。", "number"),
    ("result_wait_sec", "advanced", "SymNavi の結果を待つ秒数", "既定 120 秒。時間のかかる時だけ増やす。", "number"),
    ("cscript_path", "advanced", "cscript.exe", "Excel 経由の予備の取り出しで使う。ACE が 32bit の時は C:\\Windows\\SysWOW64\\cscript.exe。", "file:.exe"),
];

pub fn path_keys() -> Vec<&'static str> {
    EDITABLE.iter().filter(|e| e.4 == "dir" || e.4.starts_with("file")).map(|e| e.0).collect()
}

/// 入っていない項目の値（Python 版 DEFAULTS と同じ並び）
pub fn defaults() -> Map<String, J> {
    let v = json!({
        "rne_path": "", "symnavi_exe": "C:\\NAVICL\\bin\\SymNavi.exe", "symnavi_server": "NlmFaNgyNavd",
        "shared_dir": "", "conditions_export_dir": "", "export_dir": "{DATA}/export", "log_dir": "", "work_dir": "{DATA}/work",
        "startup_wait_sec": 20, "result_wait_sec": 120, "cscript_path": "C:\\Windows\\System32\\cscript.exe",
        "lock_wait_sec": 10, "log_keep_days": 90,
    });
    v.as_object().unwrap().clone()
}

pub fn expand(value: &str, paths: &Paths) -> String {
    value.replace("{DATA}", &paths.base.to_string_lossy()).replace("{APP_ROOT}", &app_root().to_string_lossy())
}

/// フルパスか（C:\…・\\サーバー\…・/…）。Windows の形はどの OS でも見分ける
pub fn is_full_path(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    if Path::new(text).is_absolute() {
        return true;
    }
    // ntpath.isabs: "\\" か "/" で始まる、または "X:\" / "X:/"
    let b = text.as_bytes();
    if b[0] == b'\\' || b[0] == b'/' {
        return true;
    }
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Python の str(v)（設定の値を文字として扱う所）
pub fn value_text(v: &J) -> String {
    match v {
        J::Null => String::new(),
        J::String(s) => s.clone(),
        J::Bool(b) => if *b { "True".into() } else { "False".into() },
        J::Number(_) => pyjson::dumps_plain(v),
        other => pyjson::dumps_plain(other),
    }
}

/// Python の repr（ログに「k: 'a' → 'b'」と書く所）
fn py_repr(v: &J) -> String {
    match v {
        J::Null => "None".into(),
        J::String(s) => {
            let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
            let mut out = String::new();
            out.push(q);
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c == q => {
                        out.push('\\');
                        out.push(c);
                    }
                    c => out.push(c),
                }
            }
            out.push(q);
            out
        }
        J::Bool(b) => if *b { "True".into() } else { "False".into() },
        other => pyjson::dumps_plain(other),
    }
}

pub struct Settings {
    pub paths: Paths,
    pub file: PathBuf,
    pub old_local_file: PathBuf,
}

impl Settings {
    pub fn new(paths: &Paths) -> Settings {
        Settings { paths: paths.clone(), file: paths.tool_config().join("settings.json"), old_local_file: paths.config().join("settings.json") }
    }

    fn user(&self) -> Map<String, J> {
        std::fs::read(&self.file)
            .ok()
            .and_then(|b| {
                let s = String::from_utf8_lossy(&b).to_string();
                serde_json::from_str::<J>(s.trim_start_matches('\u{feff}')).ok()
            })
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    pub fn load(&self) -> Map<String, J> {
        let mut d = defaults();
        for (k, v) in self.user() {
            match (v.as_object(), d.get(&k).and_then(|x| x.as_object()).cloned()) {
                (Some(vo), Some(mut base)) => {
                    for (a, b) in vo {
                        base.insert(a.clone(), b.clone());
                    }
                    d.insert(k, J::Object(base));
                }
                _ => {
                    d.insert(k, v);
                }
            }
        }
        d
    }

    pub fn revision(&self) -> String {
        let raw = std::fs::read(&self.file).unwrap_or_default();
        let h = Sha1::digest(&raw);
        h.iter().map(|b| format!("{b:02x}")).collect::<String>()[..12].to_string()
    }

    pub fn resolved(&self) -> Map<String, J> {
        let s = self.load();
        let mut out = s.clone();
        for k in ["shared_dir", "rne_path", "symnavi_exe", "export_dir", "conditions_export_dir", "log_dir", "work_dir", "cscript_path"] {
            let v = s.get(k).map(value_text).unwrap_or_default();
            out.insert(k.into(), J::String(expand(&v, &self.paths)));
        }
        let configured = !out["shared_dir"].as_str().unwrap_or("").is_empty();
        out.insert("shared_configured".into(), J::Bool(configured));
        if !configured {
            out.insert("shared_dir".into(), J::String(self.paths.base.join("shared").to_string_lossy().to_string()));
        }
        out
    }

    /// 変えた項目を書く。戻りは (新しい版, ログに書く変更の行)
    pub fn save(&self, changes: &Map<String, J>, base_rev: &str) -> Result<(String, Vec<String>)> {
        if base_rev != self.revision() {
            return Err(AppError::new(Kind::SettingsError, "別のタブで設定が保存されています。読み直してから変更してください。"));
        }
        let mut cur = self.user();
        let defaults = defaults();
        let mut lines = Vec::new();
        for (k, v) in changes {
            if !EDITABLE.iter().any(|e| e.0 == k) {
                continue;
            }
            let v: J = if k == "startup_wait_sec" || k == "result_wait_sec" {
                let text = value_text(v);
                let n: i64 = text.trim().parse().map_err(|_| AppError::new(Kind::SettingsInputError, "秒数は数字で入れてください。"))?;
                if !(1..=3600).contains(&n) {
                    return Err(AppError::new(Kind::SettingsInputError, "秒数は 1〜3600 で入れてください。"));
                }
                J::from(n)
            } else {
                // Python: str(v or "")。空・False・0 は空欄
                let falsy = match v {
                    J::Null => true,
                    J::Bool(b) => !b,
                    J::Number(x) => x.as_f64() == Some(0.0),
                    J::String(x) => x.is_empty(),
                    J::Array(a) => a.is_empty(),
                    J::Object(o) => o.is_empty(),
                };
                let text = if falsy { String::new() } else { value_text(v) };
                let text = text.trim().trim_matches('"').to_string();
                if k == "log_dir" && !text.is_empty() && !is_full_path(&expand(&text, &self.paths)) {
                    return Err(AppError::new(Kind::SettingsInputError,
                        "ログの出力パスはフルパスで入れてください（例 \\\\サーバー\\共有\\logs）。空欄ならこの PC の logs に書きます。"));
                }
                J::String(text)
            };
            let before = cur.get(k).cloned().or_else(|| defaults.get(k).cloned()).unwrap_or(J::Null);
            cur.insert(k.clone(), v.clone());
            if before != v {
                lines.push(format!("{k}: {} → {}", py_repr(&before), py_repr(&v)));
            }
        }
        for (k, v) in defaults {
            cur.entry(k).or_insert(v);
        }
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(self.file.parent().unwrap())?;
            let name = self.file.file_name().unwrap().to_string_lossy().to_string();
            let tmp = self.file.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
            std::fs::write(&tmp, pyjson::text_mode(&pyjson::dumps_indent(&J::Object(cur.clone()), 2)))?;
            std::fs::rename(&tmp, &self.file)
        };
        write().map_err(|e| {
            AppError::new(Kind::SettingsInputError, format!(
                "ツールのフォルダの設定に書けません（{}: {e}）。共有フォルダの書き込みの権限を確かめてください。", self.file.display()))
        })?;
        Ok((self.revision(), lines))
    }
}

pub fn s<'a>(m: &'a Map<String, J>, k: &str) -> String {
    m.get(k).map(value_text).unwrap_or_default()
}

pub fn n(m: &Map<String, J>, k: &str, default: f64) -> f64 {
    match m.get(k) {
        Some(J::Number(x)) => x.as_f64().unwrap_or(default),
        Some(J::String(x)) => x.trim().parse().unwrap_or(default),
        _ => default,
    }
}
