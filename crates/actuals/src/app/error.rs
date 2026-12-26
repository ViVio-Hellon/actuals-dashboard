//! 画面へ返す断りと、処理の失敗（Python 版の例外の代わり）。
//!
//! kind は Python 版の例外の名前と同じにする（ログの「エラーの種類」が前と同じに読めるように）。
//! 業務上ありうる断り（入力の誤り・別の人が保存中 など）は expected = true（ログは WARNING「中断」）。
use std::fmt;

use serde_json::Value as J;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 画面にそのまま出す断り（422）
    UserError,
    /// 条件表の入力の誤り
    ConditionError,
    /// 画面が見ていた内容のあとに、別の PC（タブ）が保存していた（409）
    Conflict,
    /// 別の PC が書いている（ロックが取れない）
    SharedBusy,
    /// 共有フォルダに届かない
    SharedUnreachable,
    /// 設定の版が違う（409）
    SettingsError,
    /// 設定の入力の誤り（422）
    SettingsInputError,
    /// パスの入力の誤り（422）
    PathInputError,
    /// 取り込む表の誤り（422）
    ImportError,
    /// 取り込み元のファイルの誤り（無い・壊れている・表が無い）
    SourceError,
    /// 値の誤り（Python の ValueError）
    ValueError,
    /// それ以外（ファイル・SQLite・思わぬ失敗）
    Internal(String),
}

#[derive(Clone, Debug)]
pub struct AppError {
    pub kind: Kind,
    pub message: String,
    /// Conflict のとき、いまの値
    pub current: Option<J>,
    /// 条件表の誤り（1 行 1 件）
    pub problems: Vec<String>,
    /// 発生箇所（スタックトレースの代わり）
    pub trace: String,
    /// ログに残したエラー番号（同じ失敗は 1 回だけ残す。写しても同じ番号）
    pub log_ref: std::sync::Arc<std::sync::OnceLock<String>>,
}

impl AppError {
    #[track_caller]
    pub fn new(kind: Kind, message: impl Into<String>) -> AppError {
        let loc = std::panic::Location::caller();
        let bt = std::backtrace::Backtrace::capture();
        let trace = match bt.status() {
            std::backtrace::BacktraceStatus::Captured => format!("  at {}:{}\n{bt}", loc.file(), loc.line()),
            _ => format!("  at {}:{}", loc.file(), loc.line()),
        };
        AppError { kind, message: message.into(), current: None, problems: Vec::new(), trace, log_ref: Default::default() }
    }

    #[track_caller]
    pub fn user(m: impl Into<String>) -> AppError {
        AppError::new(Kind::UserError, m)
    }

    #[track_caller]
    pub fn internal(type_name: &str, m: impl Into<String>) -> AppError {
        AppError::new(Kind::Internal(type_name.to_string()), m)
    }

    pub fn with_current(mut self, c: J) -> AppError {
        self.current = Some(c);
        self
    }

    pub fn type_name(&self) -> String {
        match &self.kind {
            Kind::UserError => "UserError".into(),
            Kind::ConditionError => "ConditionError".into(),
            Kind::Conflict => "Conflict".into(),
            Kind::SharedBusy => "SharedBusy".into(),
            Kind::SharedUnreachable => "SharedUnreachable".into(),
            Kind::SourceError => "SourceError".into(),
            Kind::SettingsError => "SettingsError".into(),
            Kind::SettingsInputError => "SettingsInputError".into(),
            Kind::PathInputError => "PathInputError".into(),
            Kind::ImportError => "ImportError_".into(),
            Kind::ValueError => "ValueError".into(),
            Kind::Internal(n) => n.clone(),
        }
    }

    /// 業務上ありうる断りか（Python 版 service の logsetup.expected_errors と同じ並び）
    pub fn expected(&self) -> bool {
        // ConditionError・ValueError は Python 版でも並びに無い（ERROR として残る）
        !matches!(self.kind, Kind::Internal(_) | Kind::ConditionError | Kind::ValueError)
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for AppError {}

impl From<rusqlite::Error> for AppError {
    #[track_caller]
    fn from(e: rusqlite::Error) -> AppError {
        AppError::internal("sqlite3.Error", e.to_string())
    }
}

impl From<std::io::Error> for AppError {
    #[track_caller]
    fn from(e: std::io::Error) -> AppError {
        AppError::internal("OSError", e.to_string())
    }
}

impl From<serde_json::Error> for AppError {
    #[track_caller]
    fn from(e: serde_json::Error) -> AppError {
        AppError::internal("JSONDecodeError", e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, AppError>;
