//! RNE（倉入実績）の列名（Python 版 columns.py）。列の位置ではなく名前で読む。

pub const LOT: &str = "ﾛｯﾄ番号";
pub const CAST: &str = "鋳造番号";
pub const INSP: &str = "検査番号";
pub const ORDER: &str = "ｵｰﾀﾞｰ番号";
pub const USE: &str = "用途ｺｰﾄﾞ";
pub const O_MAT: &str = "ｵｰﾀﾞｰ材質";
pub const O_TMP: &str = "ｵｰﾀﾞｰ調質";
pub const O_T: &str = "ｵｰﾀﾞｰ板厚";
pub const O_W: &str = "ｵｰﾀﾞｰ板幅";
pub const O_L: &str = "ｵｰﾀﾞｰ板丈";
pub const M_MAT: &str = "製造材質";
pub const M_TMP: &str = "製造調質";
pub const M_T: &str = "製造板厚";
pub const M_W: &str = "製造板幅";
pub const M_L: &str = "製造板丈";
pub const SHAPE: &str = "形状";
pub const VC: &str = "VC";
pub const KURA_DATE: &str = "最小の倉入完了_年月日";
pub const WEIGHT: &str = "実績_倉入重量";
pub const SG: &str = "比重";
pub const UNIT_W: &str = "製品単重";
pub const COURSE: &str = "実績_設備ｺｰｽ";
pub const BOX_END: &str = "BOX実績_作業終了_年月日時分秒";
pub const BOX_DATE: &str = "BOX実績_作業終了_日付";
pub const FACE_VC: &str = "表VC";
pub const BACK_VC: &str = "裏VC";

/// 受領ブックの DATA シートの列順（34 列）
pub const DATA_COLUMNS: [&str; 34] = [
    LOT, CAST, INSP, ORDER, USE, O_MAT, O_TMP, O_T, O_W, O_L, M_MAT, M_TMP, M_T, M_W, M_L, SHAPE, "表面", "加工",
    "表面加工", "洗浄", VC, KURA_DATE, WEIGHT, SG, "受注枚数", "設計枚数", UNIT_W, COURSE, "残仕掛設備ｺｰｽ",
    "ｺﾝﾏ5本ｶｰﾄﾞ区分", "BOX実績_設備名", BOX_END, "BOX実績_作業終了_直", BOX_DATE,
];

/// 判定・計算・集計に使う列。無ければ取り込まない
pub const REQUIRED: [&str; 23] = [
    LOT, INSP, ORDER, USE, O_MAT, O_TMP, O_T, O_W, O_L, M_MAT, M_TMP, M_T, M_W, M_L, SHAPE, VC, KURA_DATE, WEIGHT,
    SG, UNIT_W, COURSE, BOX_END, BOX_DATE,
];

pub const BASES: [&str; 2] = ["製造", "ｵｰﾀﾞｰ"];

/// 寸法と材質を「製造」と「ｵｰﾀﾞｰ」のどちらで見るか（mat, tmp, t, w, l）
pub struct Basis {
    pub mat: &'static str,
    pub tmp: &'static str,
    pub t: &'static str,
    pub w: &'static str,
    pub l: &'static str,
}

pub fn basis(name: &str) -> Basis {
    if name == "ｵｰﾀﾞｰ" {
        Basis { mat: O_MAT, tmp: O_TMP, t: O_T, w: O_W, l: O_L }
    } else {
        Basis { mat: M_MAT, tmp: M_TMP, t: M_T, w: M_W, l: M_L }
    }
}

pub fn missing_required<'a>(columns: impl IntoIterator<Item = &'a str>) -> Vec<&'static str> {
    let have: std::collections::HashSet<&str> = columns.into_iter().collect();
    REQUIRED.iter().copied().filter(|c| !have.contains(c)).collect()
}
