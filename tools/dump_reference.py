"""Python 版の結果を JSON に書き出す（Rust 版の試験が突き合わせる正解。移行が終わった後も試験の資料として残す）。

    python tools/dump_reference.py

crates/actuals/tests/reference/ に書く:
  core.json           … VBA 互換の関数・条件表・ロットごとの判定（経過つき）・月／年の集計・明細・グラフの描画計画
  stored_lot.json     … 共有の蓄積に入れるロットの JSON（Rust 版も 1 文字も違えずに書く）
  settings_saved.json … 設定を保存した時の settings.json
  io.json             … 取り込み（xls・貼り付け・.sqlite3）と CSV の書き出しの結果
"""
import json
import sys
from datetime import datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from actuals import aggregate as A  # noqa: E402
from actuals import charts  # noqa: E402
from actuals.conditions import (ConditionSet, blank_warnings, default_conditions, parse_cell, validate,  # noqa: E402
                                vba_sheet_conditions)
from actuals.engine import GENBA, TAIYO, classify, compute_lot, mat_match  # noqa: E402
from actuals.vba_compat import (excel_value, format_fixed, like_contains, variant_cmp, vba_round,  # noqa: E402
                                vba_val)

OUT = ROOT / "crates" / "actuals" / "tests" / "reference"


def enc(v):
    """値を型つきで書く（Rust 側で Python の型と同じに戻すため）"""
    if v is None:
        return {"t": "empty"}
    if isinstance(v, bool):
        return {"t": "bool", "v": v}
    if isinstance(v, int):
        return {"t": "int", "v": v}
    if isinstance(v, float):
        return {"t": "float", "v": v}
    if isinstance(v, datetime):
        return {"t": "date", "v": v.strftime("%Y-%m-%d %H:%M:%S")}
    return {"t": "text", "v": str(v)}


def days_in(y, m):
    import calendar
    return calendar.monthrange(y, m)[1]


VALUES = [None, "", " ", "0", "01", "1", "-1", "+3", "1.5", ".5", "5.", "1e3", "1E-2", "1d3", "1e", "12.5mm", " 1 2 ",
          "H14", "1,234", "12,345.6", "1,23", "2022-06-01", "2022/6/1 15:36", "2022-06-01 15:36:30", "2022-13-01",
          "61S", "R61S", "3SR", "*", "532H", "A", "a", "ｱ", "全角", 0, 1, 30, -5, 2.5, 1.005, 2.675, 0.1, 423.31000000000006,
          1e15, 123456789012.5, True, False, datetime(2022, 6, 1, 15, 36, 30)]


def vba_battery():
    out = {"values": [enc(v) for v in VALUES]}
    out["val"] = [vba_val(v) for v in VALUES]
    out["excel"] = [enc(excel_value(v)) for v in VALUES]
    out["like"] = [like_contains(v, "S") for v in VALUES]
    rounds = []
    for x in [1.005, 2.675, 0.125, -1.5, -2.5, 0.5, 1.5, 423.31000000000006, 9.995, 1234.5678, 1e-7, 0.0, 99999.995]:
        rounds.append([x, vba_round(x, 0), vba_round(x, 2), vba_round(x, 3), format_fixed(x, 2), format_fixed(x, 3)])
    out["round"] = rounds
    out["format_fixed_other"] = [format_fixed(v, 2) for v in [None, "", "61S", 5, 2.5]]
    cmp_ = []
    for a in VALUES:
        for b in VALUES:
            cmp_.append(variant_cmp(a, b))
    out["cmp"] = cmp_
    mats = ["*", "61S", "-99*,3N*,1070", "3N*", "1070", "a、b", "*x", 1070, None]
    out["mat_cases"] = [enc(m) for m in mats]
    out["mat"] = [[mat_match(m, v) for v in VALUES] for m in mats]
    return out


def conditions_battery():
    cells = ["", " ", "*", "＊", "12", "１２．５", "12.0", "+3", "-2", ".5", "5.", "3SR", " 3SR ", "1e3", "abc", "1,2"]
    out = {"default": default_conditions().to_dict(), "vba_sheet": vba_sheet_conditions().to_dict()}
    out["parse"] = {k: [enc(parse_cell(k, c)) for c in cells] for k in ("num", "mat", "name", "flag")}
    out["parse_cells"] = cells
    bad = default_conditions()
    bad.rows[0]["vc"] = "x"
    bad.rows[1]["t_min"] = "abc"
    bad.basis_main = "?"
    out["validate_bad"] = {"conditions": bad.to_dict(), "problems": validate(bad)}
    out["blank_warnings_vba"] = blank_warnings(vba_sheet_conditions())
    d = default_conditions().to_dict()
    d["order"] = ["x", 99, 2, 2]
    out["order_case"] = {"input": d["order"], "order": ConditionSet.from_dict(d).order}
    return out


def raw_rows(g, as_text=False):
    rows = g["rows"]
    if as_text:
        rows = [{k: ("" if v is None else str(v)) for k, v in r.items()} for r in rows]
    return rows


def lot_results(rows, cs, trace_first=0):
    out = []
    for i, raw in enumerate(rows):
        lot = compute_lot(raw)
        j = classify(lot, cs, want_trace=i < trace_first)
        out.append({"lot": lot.lot, "auto": j.group, "simul": j.simul, "unit_w": lot.unit_w, "count": lot.count,
                    "weight": lot.weight, "is_plate": lot.is_plate, "shape10": lot.shape10, "choku": lot.choku,
                    "genba": list(lot.genba), "taiyo": list(lot.taiyo), "trace": j.trace})
    return out


def aggregates(rows, cs, overrides, y, m):
    rs = A.make_rows(rows, cs, overrides)
    names = cs.names()
    out = {}
    for cal in (GENBA, TAIYO):
        mat = A.month_matrix(rs, names, cal, y, m)
        sels = [A.ALL] + [g for g in range(1, 16) if names[g - 1]]
        det = {}
        for sel in sels:
            d = A.detail_rows(rs, cal, y, m, sel)
            sh = A.shift_daily(d, cal)
            tw, tc, tname = A.selected_total(mat, names, sel)
            det[str(sel)] = {"records": [A.detail_record(r, cal) for r in d],
                             "shift": {str(k): sh[k] for k in (1, 2, 3)}, "total": [tw, tc, tname],
                             "charts": charts.month_charts(f"{tname}　日別", tw, tc, sh, days_in(y, m), y, m,
                                                           with_shift=cal == GENBA,
                                                           shift_note="太陽暦では直を出しません（旧ツールと同じ）" if cal == TAIYO else "")}
        hits = A.hit_counts(rs, cal, y, m)
        ym = A.year_matrix(rs, names, cal, y if m >= 4 else y - 1)
        out[cal] = {"month": mat, "detail": det, "hits": {str(k): v for k, v in hits.items()}, "year": ym,
                    "year_charts": charts.year_charts(ym["fy"], ym["months"], ym["groups"])}
    return out


def store_files():
    import os
    import shutil
    import tempfile
    from actuals.stores import _dumps
    g = json.loads((ROOT / "tests" / "fixtures" / "golden_202206.json").read_text(encoding="utf-8"))
    r = g["rows"][0]
    (OUT / "stored_lot.json").write_text(_dumps({k: r.get(k) for k in g["header"]}), encoding="utf-8")
    tmp = Path(tempfile.mkdtemp())
    old = os.environ.get("ACTUALS_TOOL_CONFIG")
    os.environ["ACTUALS_TOOL_CONFIG"] = str(tmp / "tool")
    try:
        from actuals.settings import Paths, Settings
        s = Settings(Paths(tmp / "pc1"))
        s.save({"shared_dir": r"\\srv\share\actuals"}, s.revision())
        # Windows の Python は改行を \r\n で書く。正解は \n にそろえて置く（Rust 版の試験は OS に合わせて比べる）
        (OUT / "settings_saved.json").write_bytes((tmp / "tool" / "settings.json").read_bytes().replace(b"\r\n", b"\n"))
    finally:
        if old is None:
            os.environ.pop("ACTUALS_TOOL_CONFIG", None)
        else:
            os.environ["ACTUALS_TOOL_CONFIG"] = old
        shutil.rmtree(tmp, ignore_errors=True)


PASTE = ("\ufeffﾛｯﾄ番号\t実績_倉入重量\t備考\t\n"
         "L001\t1,234\t\"改行\nを含む\"\t\n"
         "\t\t\t\n"
         "L002\t0012\t\"引用\"\"符\"後ろ\t余り\textra\r\n"
         "L003\r\n  \t \n")


def io_files(g):
    import shutil
    import tempfile
    from actuals import export, source
    from actuals.vendor.xls_reader import _excel_date, _num_text, read_xls
    from tests.helpers import write_source
    fx = ROOT / "crates" / "actuals" / "tests" / "fixtures" / "symnavi_page1.xls"
    tmp = Path(tempfile.mkdtemp())
    try:
        name, lines = read_xls(fx)
        hx, rx = source.read_xls_bytes(fx.read_bytes(), tmp / "up")
        tsv = "\n".join("\t".join(r) for r in lines[:120])     # xls の中身を Excel から貼った時と同じ文字
        hp, rp = source.parse_pasted(tsv)
        hq, rq = source.parse_pasted(PASTE)
        db = write_source(tmp / "KURAIRE.sqlite3", g["header"], g["rows"][:50])
        sq = source.read_sqlite(db, tmp / "cache")
        rows = [[r.get(h) for h in ("ﾛｯﾄ番号", "実績_倉入重量", "VC")] for r in g["rows"][:5]]
        rows += [["0123", 1.5, None], ["a,b", True, 'q"'], ["00", "0", 100.0]]
        p = export.write_csv(tmp / "out", "月集計 2022/06", ["ロット", "重量", "VC"], rows)
        csv_text = p.read_bytes().decode("utf-8")
        dates = [0, 1, 44713.65, 44713.999994, 44713.5000058, 44714.0, 59.5, 60, 61, 2958465.9999]
        nums = [0, 12, -3, 0.1 + 0.2, 1e15, 1e16, 123456789.123456789, -0.000012345, 2.5]
        return {"xls": {"sheet": name, "rows": lines}, "xls_bytes": {"header": hx, "rows": rx},
                "paste_xls": {"header": hp, "rows": rp}, "paste": {"header": hq, "rows": rq},
                "sqlite": {"columns": sq["columns"], "rows": sq["rows"], "meta": {k: v for k, v in sq["meta"].items() if k != "generated_at"},
                           "table": sq["table"]},
                "csv": {"rows": rows, "text": csv_text, "name": p.name.rsplit("_", 2)[0],
                        "safe": [export.safe_name(x) for x in ("a/b:c", "  空白  の 名前 ", "__x__", 'q"<>|*?')]},
                "excel_date": [[v, _excel_date(v)] for v in dates], "num_text": [[v, _num_text(v)] for v in nums]}
    finally:
        shutil.rmtree(tmp, ignore_errors=True)


def main():
    g = json.loads((ROOT / "tests" / "fixtures" / "golden_202206.json").read_text(encoding="utf-8"))
    vba_cs = ConditionSet.from_dict(g["conditions"])
    sets = {"vba": vba_cs.vba_compatible(), "fixed": vba_cs, "default": default_conditions()}
    out = {"vba": vba_battery(), "conditions": conditions_battery(), "lots": {}, "agg": {}}
    for name, cs in sets.items():
        out["lots"][name] = lot_results(raw_rows(g), cs, trace_first=40)
    out["lots"]["vba_text"] = lot_results(raw_rows(g, as_text=True), sets["vba"])
    # 見る順番を変えた条件表
    moved = ConditionSet.from_dict({**default_conditions().to_dict(), "order": [9] + [n for n in range(1, 16) if n != 9]})
    out["lots"]["moved"] = lot_results(raw_rows(g), moved, trace_first=10)
    out["moved_conditions"] = moved.to_dict()
    for name in ("vba", "default"):
        out["agg"][name] = aggregates(raw_rows(g), sets[name], g["overrides"] if name == "vba" else {}, 2022, 6)
    OUT.mkdir(parents=True, exist_ok=True)
    (OUT / "core.json").write_text(json.dumps(out, ensure_ascii=False), encoding="utf-8")
    store_files()
    (OUT / "io.json").write_bytes(json.dumps(io_files(g), ensure_ascii=False, indent=1).encode("utf-8"))   # どの OS でも \n
    print("written", OUT)


if __name__ == "__main__":
    main()
