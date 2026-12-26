//! SymNavi で RNE を実行して倉入実績を取り出す（Python 版 actuals/rne_runner.extract_rows と actuals/symnavi/*）。
//!
//! 【第 4 段で移す】いまは呼び口だけ。移すまで Rust 版の「データ更新」は、その旨を返して止まる。
use std::path::PathBuf;

use super::credentials::Cred;
use super::error::{AppError, Result};
use super::runner::Report;
use crate::core::engine::Raw;

pub struct ExtractOptions {
    pub rne: PathBuf,
    pub work: PathBuf,
    pub exe: String,
    pub server: String,
    pub cred: Cred,
    pub startup_wait_sec: i64,
    pub result_wait_sec: i64,
    pub cscript_path: String,
}

/// (列, 行)。行は列名 → 文字（Excel の Page1 と同じ値）
pub fn extract_rows(_o: &ExtractOptions, _report: Report) -> Result<(Vec<String>, Vec<Raw>)> {
    Err(AppError::internal("NotImplementedError", "SymNavi 連携は Rust 版へ移している途中です（第 4 段）。"))
}

/// 残っている子プロセスをすべて終了させる。戻り値は終了させた数
pub fn kill_children() -> usize {
    0
}
