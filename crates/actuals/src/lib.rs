//! 倉入実績集計（旧 Excel VBA ブック「倉入実績グループ集計」）の処理すべて。Python 版（actuals/）からの移植。
//!
//! - core: VBA 互換・列名・条件表・判定・集計・グラフの描画計画（旧ブックと同じ結果を守る所）
//!
//! 旧ブックの結果と 1 件もずれないことを最優先にする（tests/ が受領ブックの保存値と Python 版の出力で照合する）。
pub mod app;
pub mod core;
pub mod entry;
pub mod io;
pub mod tools;
pub mod control;
pub mod web;
