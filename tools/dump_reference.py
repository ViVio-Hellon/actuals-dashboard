"""Python 版の結果を JSON に書き出す（Rust 版の試験が突き合わせる正解。移行が終わった後も試験の資料として残す）。

    python tools/dump_reference.py

crates/actuals/tests/reference/ に書く:
  core.json           … VBA 互換の関数・条件表・ロットごとの判定（経過つき）・月／年の集計・明細・グラフの描画計画
  stored_lot.json     … 共有の蓄積に入れるロットの JSON（Rust 版も 1 文字も違えずに書く）
  settings_saved.json … 設定を保存した時の settings.json
  io.json             … 取り込み（xls・貼り付け・.sqlite3）と CSV の書き出しの結果
  service.json        … 画面から呼ぶ処理を順に呼んだ結果（Rust 版の試験は同じ順に呼んで比べる）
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


VOLATILE = {"at", "updated_at", "generated_at", "pid", "elapsed", "started", "app", "fingerprint"}


def norm(v, tmp):
    """時刻・この試験の一時フォルダなど、毎回変わるものを除く（Rust 版の試験も同じ規則で除く）。"""
    import re
    if isinstance(v, dict):
        return {k: norm(x, tmp) for k, x in v.items() if k not in VOLATILE}
    if isinstance(v, (list, tuple)):
        return [norm(x, tmp) for x in v]
    if isinstance(v, str):
        from actuals.sharedfile import who
        w = who()
        v = v.replace(tmp, "<TMP>").replace("\\", "/")
        for k, tag in (("pc", "<PC>"), ("user", "<USER>")):     # この PC の名前・人の名前（CI の PC でも同じ正解になるように）
            if w.get(k):
                v = v.replace(str(w[k]), tag)
        v = re.sub(r"_\d{8}_\d{6}(\.csv|\.sqlite3)", r"_<TS>\1", v)
        return re.sub(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}", "<TIME>", v)
    return v


def service_scenario(g):
    import os
    import shutil
    import sqlite3
    import tempfile
    from actuals.service import Service, UserError
    from actuals.settings import Paths
    from tests.helpers import write_source
    tmp = Path(tempfile.mkdtemp())
    old = os.environ.get("ACTUALS_TOOL_CONFIG")
    os.environ["ACTUALS_TOOL_CONFIG"] = str(tmp / "tool")
    # 記録に残る PC・人の名前は、どの PC で作っても同じ正解になるよう決めておく（Rust の試験も同じ名前にする）
    old_who = {k: os.environ.get(k) for k in ("USERNAME", "USER", "COMPUTERNAME")}
    os.environ.update({"USERNAME": "試験者", "USER": "試験者", "COMPUTERNAME": "試験PC"})
    steps = []
    try:
        paths = Paths(tmp / "home")
        svc0 = Service(paths)
        svc0.settings.save({"shared_dir": str(tmp / "share"), "export_dir": str(tmp / "out"),
                            "conditions_export_dir": str(tmp / "cond")}, svc0.settings.revision())
        svc = Service(paths)
        src = write_source(tmp / "KURAIRE.sqlite3", g["header"], g["rows"])
        rows30 = [{k: ("" if v is None else str(v)) for k, v in r.items()} for r in g["rows"][:30]]
        rows30[3]["実績_倉入重量"] = "4321"
        paste = "\n".join(["\t".join(g["header"])] + ["\t".join(r[h] for h in g["header"]) for r in rows30])
        lots = [r["ﾛｯﾄ番号"] for r in g["rows"]]

        def call(name, *args, raw=None):
            try:
                res = raw() if raw else getattr(svc, name)(*args)
                steps.append({"call": name, "args": norm(list(args), str(tmp)), "result": norm(res, str(tmp))})
                return res
            except (UserError, ValueError, RuntimeError) as e:
                steps.append({"call": name, "args": norm(list(args), str(tmp)), "error": norm(str(e), str(tmp)),
                              "type": type(e).__name__})
                return None

        call("import_sqlite", str(src))
        call("import_paste", paste)
        call("import_overrides", g["overrides"], raw=lambda: svc.master.import_overrides(g["overrides"], "試験の訂正"))
        st = call("state")
        y, m = st["default"]["year"], st["default"]["month"]
        ov_lot = next(iter(g["overrides"]))
        call("set_override", lots[5], 7, "試験で 7 へ", None)
        call("set_override", lots[5], 8, "見ていた値が古い", None)
        call("set_override", lots[5], 8, "見た上で 8 へ", 7)
        call("set_override", "無いロット", 1, "", None)
        for cal in ("genba", "taiyo"):
            call("month", y, m, cal, "all")
        for sel in (1, 3, 9, 15):
            call("month", y, m, "genba", sel)
        call("month", y, m, "xx", "all")
        call("month", y, m, "genba", 16)
        call("cell_lots", y, m, "genba", "all", None, None)
        call("cell_lots", y, m, "genba", "unclassified", None, None)
        call("cell_lots", y, m, "genba", "3", 5, 2)
        call("cell_lots", y, m, "taiyo", "1", 10, None)
        call("year", 2022, "genba")
        call("year", 2022, "taiyo")
        call("year", 2021, "genba")
        rv = call("review", y, m, "genba")
        un = [x["lot"] for x in rv["unclassified"]][:3]
        for lot in lots[:4] + [ov_lot, lots[5]] + un:
            call("lot_detail", lot, "genba")
        call("lot_detail", lots[7], "taiyo")
        call("lot_detail", "無いロット", "genba")
        call("find_lots", "H14")
        call("find_lots", "  ")
        cond = call("conditions", y, m, "genba")
        payload = json.loads(json.dumps(cond["conditions"]))
        payload["rows"][2]["t_min"] = "5"
        payload["rows"][2]["mat"] = "A5052*, 61S"
        payload["rows"][4]["vc"] = "*"
        payload["rows"][10]["name"] = ""
        payload["order"] = [3, 1, 2] + list(range(4, 16))
        call("preview_conditions", payload, y, m, "genba")
        bad = json.loads(json.dumps(payload))
        bad["rows"][0]["t_min"] = "abc"
        call("preview_conditions", bad, y, m, "genba")
        for lot in lots[:3] + un[:1]:
            call("try_lot", payload, lot, "genba")
        call("save_conditions", {**payload, "note": "試験で保存"})
        call("save_conditions", {**payload, "note": "古い版で保存"})
        call("month", y, m, "genba", "all")
        call("export_conditions_db", raw=lambda: _cond_db(tmp / "cond" / Service.COND_EXPORT_NAME))
        for kind, sel in (("month", "all"), ("detail", "all"), ("detail", 3), ("year", "all")):
            call("export", kind, y, m, "genba", sel, 2022,
                 raw=lambda kind=kind, sel=sel: _csv_of(svc.export(kind, y, m, "genba", sel, 2022)))
        call("export", "bad", y, m, "genba", "all", 2022)
        call("history_summary")
        call("run_update")
        return {"tmp_hint": "<TMP>", "lots": lots[:8], "steps": steps}
    finally:
        if old is None:
            os.environ.pop("ACTUALS_TOOL_CONFIG", None)
        else:
            os.environ["ACTUALS_TOOL_CONFIG"] = old
        for k, v in old_who.items():
            if v is None:
                os.environ.pop(k, None)
            else:
                os.environ[k] = v
        shutil.rmtree(tmp, ignore_errors=True)


def _csv_of(res):
    return {**res, "text": Path(res["path"]).read_bytes().decode("utf-8")}


def _cond_db(p):
    import sqlite3
    con = sqlite3.connect(str(p))
    try:
        cols = [r[1] + " " + r[2] for r in con.execute('PRAGMA table_info("条件表")')]
        rows = [list(r) for r in con.execute('SELECT * FROM "条件表"')]
        types = [[con.execute(f"SELECT typeof(?)", (v,)).fetchone()[0] for v in r] for r in rows]
        info = {k: v for k, v in con.execute('SELECT * FROM "情報"') if k != "出力日時"}
        return {"columns": cols, "rows": rows, "types": types, "info": info}
    finally:
        con.close()


# ---------------------------------------------------------------- SymNavi 連携（第 4 段）
class FakeDde:
    """DDE の相手の代わり（SymNavi の画面の代わり）。Rust の試験（tests/symnavi_cases.rs の FakeDde）と同じ動き。

    plan: connect_fail = 接続を断る回数 / open = 開く命令への返事の並び（"ok" 以外は断る）/
          save = "ok"・"timeout"（返事は時間切れだがファイルはできる）・"notprocessed" / write = 保存させるファイルの種類
    """
    ERR = {"NOTPROCESSED": 0x4009, "BUSY": 0x4001, "NO_CONV": 0x400A, "EXECACKTIMEOUT": 0x4005}

    def __init__(self, plan, log, files):
        self.plan, self.log, self.files = plan, log, files
        self.cf = int(plan.get("connect_fail", 0))
        self.opens = list(plan.get("open", []))
        self.err = 0

    def last_error(self):
        return self.err

    def connect(self, service, topic):
        self.log.append(f"connect {service}/{topic}")
        if self.cf > 0:
            self.cf -= 1
            self.err = self.ERR["NO_CONV"]
            return False
        self.err = 0
        return True

    def execute(self, command, timeout_ms):
        self.log.append(command)
        if command.startswith("[Open("):
            r = self.opens.pop(0) if self.opens else (self.plan.get("open_rest") or "ok")
            if r != "ok":
                self.err = self.ERR[r]
                return False, 0, self.err
            return True, 0x8000, 0
        if command.startswith("[Save("):
            path = command[len('[Save("'):].split('"', 1)[0]
            mode = self.plan.get("save", "ok")
            if mode in ("ok", "timeout") and self.plan.get("write") != "none":
                Path(path).write_bytes(self.files[self.plan.get("write", "xls")])
            if mode == "ok":
                return True, 0x8000, 0
            self.err = self.ERR["EXECACKTIMEOUT" if mode == "timeout" else "NOTPROCESSED"]
            return False, 0, self.err
        return True, 0x8000, 0

    def pump(self, seconds):
        import time
        time.sleep(seconds)

    def close(self):
        self.log.append("close")


def symnavi_files(g):
    """SymNavi に保存させるファイルの中身（Rust の試験も同じものを作る）。"""
    xls = (ROOT / "crates" / "actuals" / "tests" / "fixtures" / "symnavi_page1.xls").read_bytes()
    txt = ("倉入実績（表題）\r\n" + "ﾛｯﾄ番号\t品名\t重量\r\n" + "A001\tＳＵＳ板\t1,234.50\r\n" + "A002\t鋼板\t35.000\r\n"
           + "\r\n" + "合計 2 件\r\n").encode("cp932")
    dup = ("ﾛｯﾄ番号\tBOX番号\tBox番号\t\tﾛｯﾄ番号\r\nB1\tx\ty\tz\tw\r\nB2\r\n").encode("cp932")
    return {"xls": xls, "txt": txt, "dup": dup, "empty": b""}


SYMNAVI_FLOWS = [
    ("ok", {"connect_fail": 2, "open": ["NOTPROCESSED", "BUSY"], "save": "ok", "write": "xls"}, {}),
    ("text_in_xls_name", {"save": "ok", "write": "txt"}, {}),
    ("dup_columns", {"save": "timeout", "write": "dup"}, {}),
    ("no_file", {"save": "ok", "write": "none"}, {"result_wait_sec": 1}),
    ("empty_file", {"save": "ok", "write": "empty"}, {"result_wait_sec": 1}),
    ("no_connect", {"connect_fail": 99}, {"startup_wait_sec": 2}),
    ("open_refused", {"open_rest": "NOTPROCESSED"}, {"startup_wait_sec": 2}),
    ("save_refused", {"save": "notprocessed"}, {"startup_wait_sec": 1}),
    ("no_login", {}, {"cred": {"id": "", "pass": ""}}),
    ("no_rne", {}, {"rne": "none.RNE"}),
]


def symnavi_cases(g):
    import shutil
    import tempfile
    from actuals import rne_runner
    from actuals.symnavi.extract import dde as D
    from actuals.symnavi.extract import naviapi as N
    from actuals.symnavi.extract import symnavi as S
    from actuals.symnavi.extract import winwatch as W
    from actuals.symnavi.transform import tsv_reader as T
    from actuals.symnavi.transform import xls_reader as X
    tmp = Path(tempfile.mkdtemp())
    out = {}
    try:
        nums = ["35.000", "1220.00", "1,234.50", "-0.00", "0012", "001.50", "12,34", "1,234,567.890", " 7.10 ", "abc", "",
                "-12", "0.0", "1e5", "１２", "1,23", "-0", "10.", ".5", "12.3400"]
        out["norm_number"] = [[v, N.norm_number(v)] for v in nums]
        out["unique_columns"] = [T.unique_columns(c) for c in
                                 [["a", "A", "a_2", "a"], ["BOX番号", "Box番号", "box番号_2"], ["x", "y"], ["Straße", "STRASSE"]]]
        tsvs = {"plain": "a\tb\tc\n1\t2\t3\n4\t5\n6\t7\t8\t9\n\n\n10\t\t\n".encode(),
                "bom_crlf": b"\xef\xbb\xbf\x20col\r\n\tx\r\n1\t2\r\n\r\n",
                "quotes": 'h1\t"h2"\n"a\tb"\tc\n'.encode(), "cr": b"a\rb\r1\r", "dup": "k\tK\t\n1\t2\t3\n".encode()}
        rt = {}
        for name, b in tsvs.items():
            p = tmp / f"{name}.tsv"
            p.write_bytes(b)
            rt[name] = list(T.read_tsv(p))
        out["read_tsv"] = rt
        files = symnavi_files(g)
        texts = {"titled": (files["txt"], "TXT", "cp932"), "dup": (files["dup"], "TXT", "cp932"),
                 "csv": ('"ﾛｯﾄ番号","品名"\r\n"C1","a,b"\r\n"C2","改\n行"\r\n'.encode("cp932"), "CSV", "cp932"),
                 "bom": (b"\xef\xbb\xbfx\ty\n1\t2\n", "TXT", "cp932"), "utf8": ("x\ty\n漢\t字\n".encode(), "TXT", "utf-8"),
                 "nul": (b"\x00\x01PK", "TXT", "cp932"), "blank": (b" \t \r\n\r\n", "TXT", "cp932"),
                 "lines": ("a\tb\x0bc\td\x1ce\tf\u2028g\th\r\ni\tj".encode("utf-8"), "TXT", "utf-8"),
                 "footer_only": ("a\tb\n1\t2\nnote\nend\n".encode(), "TXT", "utf-8")}
        tt = {}
        for name, (b, fmt, enc_) in texts.items():
            src, dst = tmp / f"t_{name}.txt", tmp / f"t_{name}.tsv"
            src.write_bytes(b)
            try:
                r = S.text_to_tsv(src, dst, fmt, encoding=enc_)
                tt[name] = {"ret": list(r), "out": dst.read_bytes().decode("utf-8")}
            except S.ExtractError as e:
                tt[name] = {"error": str(e).replace(str(tmp), "<TMP>").replace("\\", "/"), "code": e.code}
        out["text_to_tsv"] = tt
        dst = tmp / "x.tsv"
        r = X.xls_to_tsv(ROOT / "crates" / "actuals" / "tests" / "fixtures" / "symnavi_page1.xls", dst, "Page1")
        out["xls_to_tsv"] = {"ret": list(r), "out": dst.read_bytes().decode("utf-8")}
        jobs = {
            "ok": ({"ok": True, "fields": 3, "records": 2, "cols": [{"what": "cp", "kind": 1, "name": "ﾛｯﾄ番号"}, {"what": "di", "kind": 3, "name": "x"},
                                                                   {"what": "di", "kind": "4", "name": "重量"}, {"what": "di", "kind": 4, "name": "品名"}]},
                   "A1\t1,234.500\t板\\r\\n厚\nA2\t0012\t\t\n"),
            "crlf": ({"ok": True, "fields": 2, "records": 2, "cols": [{"what": "cp", "kind": 1, "name": "a"}, {"what": "cp", "kind": 1, "name": "b"}]}, "1\t2\r\n3\t4\r\n"),
            "not_ok": ({"ok": False, "error": "ログインできません"}, ""),
            "names": ({"ok": True, "fields": 2, "cols": [{"what": "cp", "kind": 1, "name": "a"}]}, "1\t2\n"),
            "blank_name": ({"ok": True, "fields": 1, "cols": [{"what": "cp", "kind": 1, "name": ""}]}, "1\n"),
            "count": ({"ok": True, "fields": 1, "records": 3, "cols": [{"what": "cp", "kind": 1, "name": "a"}]}, "1\n2\n"),
            "width": ({"ok": True, "fields": 2, "records": 0, "cols": [{"what": "cp", "kind": 1, "name": "a"}, {"what": "di", "kind": 4, "name": "b"}]}, "1\t2\n3\n"),
        }
        bt = {}
        for name, (job, text) in jobs.items():
            p = tmp / f"api_{name}.txt"
            p.write_bytes(text.encode("utf-8"))
            job = {**job, "out": str(p)}
            d = tmp / f"api_{name}.tsv"
            try:
                r = N.build_tsv(job, d)
                bt[name] = {"ret": list(r), "out": d.read_bytes().decode("utf-8"), "header": N.header_of(job)}
            except N.NaviApiError as e:
                bt[name] = {"error": str(e)}
        out["build_tsv"] = bt
        out["wait_text"] = [S.SymNaviExtractor.wait_text(None, sec, 120, dlg) for sec, dlg in
                            [(3, {}), (35, {}), (40, {"text": "SymNavi のエラー:「x」"}), (0, {"text": ""})]]
        out["kv"] = S._kv("wait sec=5 limit=300 file=-1 own_books=0 x")
        out["flows"] = symnavi_flows(g, tmp)
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    return out


def symnavi_flows(g, tmp):
    """SymNavi の画面の代わり（FakeDde）で、データ更新の取り出しを通す。窓・VBScript・拡張 API は使えないものとして動かす
    （どの OS でも同じ正解になるように。Rust の試験は SymNaviExtractor.offline で同じにする）。"""
    from actuals import rne_runner
    from actuals.symnavi.extract import dde as D
    from actuals.symnavi.extract import naviapi as N
    from actuals.symnavi.extract import symnavi as S
    from actuals.symnavi.extract import winwatch as W
    files = symnavi_files(g)
    saved = (W.available, S.SymNaviExtractor._start, S.VbsRunner.run, N.run_probe, D.Win32Dde)

    def no_vbs(self, script, args, on_line=None):
        raise S.ExtractError("VBScript の実行は Windows でのみ可能です（検証には extract.mode=tsv_dir を使ってください）", "ENV-002")

    def no_api(*a, **k):
        raise N.NaviApiError("拡張 API は Windows でのみ使えます")

    flows = {}
    try:
        W.available = lambda: False
        S.SymNaviExtractor._start = lambda self: None
        S.VbsRunner.run = no_vbs
        N.run_probe = no_api
        for name, plan, opt in SYMNAVI_FLOWS:
            work = tmp / f"flow_{name}"
            work.mkdir()
            rne = work / "梱包実績(当月_倉入れ日付順).RNE"
            rne.write_bytes(b"RNE")
            log = []
            D.Win32Dde = lambda: FakeDde(plan, log, files)
            cred = opt.get("cred", {"id": "user1", "pass": "secret-pass"})
            try:
                got = rne_runner.extract_rows(work / opt["rne"] if "rne" in opt else rne, work, str(work / "SymNavi.exe"), "SRV", cred,
                                              opt.get("startup_wait_sec", 20), opt.get("result_wait_sec", 120), "", lambda f, t: None)
                res = {"columns": got["columns"], "count": len(got["rows"]), "head": got["rows"][:3], "tail": got["rows"][-2:]}
            except Exception as e:  # noqa: BLE001
                res = {"error": str(e), "type": type(e).__name__}
            res["dde"] = log
            res["left"] = sorted(p.name for p in work.iterdir() if p.name != rne.name and p.is_file())
            flows[name] = norm(res, str(tmp))
    finally:
        W.available, S.SymNaviExtractor._start, S.VbsRunner.run, N.run_probe, D.Win32Dde = saved
    return flows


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
    (OUT / "service.json").write_bytes(json.dumps(service_scenario(g), ensure_ascii=False, indent=1).encode("utf-8"))
    (OUT / "symnavi.json").write_bytes(json.dumps(symnavi_cases(g), ensure_ascii=False, indent=1).encode("utf-8"))
    print("written", OUT)


if __name__ == "__main__":
    main()
