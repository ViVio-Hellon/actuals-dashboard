"""試験用の .xls（SymNavi が保存する形に近いもの）を作る。作り直す時だけ使う（xlwt が要る。ツール本体には要らない）。

  PYTHONPATH=<xlwt の場所> python tools/make_xls_fixture.py

受領ブックの 2022 年 6 月の実績（tests/fixtures/golden_202206.json）の先頭 300 行を Page1 に、
日時は日付の表示形式のセル、数は数のセル、文字は共有文字列で書く。2 枚目に別のシートも置く。
"""
import json
import sys
from datetime import datetime
from pathlib import Path

import xlwt

ROOT = Path(__file__).resolve().parents[1]
g = json.loads((ROOT / "tests" / "fixtures" / "golden_202206.json").read_text(encoding="utf-8"))
wb = xlwt.Workbook(encoding="utf-8")
other = wb.add_sheet("説明")
other.write(0, 0, "このシートは読まない")
ws = wb.add_sheet("Page1")
dt = xlwt.easyxf(num_format_str="yyyy/mm/dd hh:mm:ss")
d0 = xlwt.easyxf(num_format_str="yyyy/m/d")
for c, h in enumerate(g["header"]):
    ws.write(0, c, h)
for r, row in enumerate(g["rows"][:300], start=1):
    for c, h in enumerate(g["header"]):
        v = row.get(h)
        if v is None:
            continue
        if isinstance(v, str) and len(v) == 19 and v[4] == "-" and v[10] == " ":
            ws.write(r, c, datetime.strptime(v, "%Y-%m-%d %H:%M:%S"), dt)
        else:
            ws.write(r, c, v)
ws.write(302, 0, datetime(2022, 6, 30), d0)     # 時刻が 0 の日付
ws.write(302, 1, 0.1 + 0.2)                     # 有効 15 桁
ws.write(302, 2, -12.5)
ws.write(302, 3, True)
ws.write(302, 4, "長い文字" * 3000)              # 共有文字列が CONTINUE にまたがる
out = ROOT / "crates" / "actuals" / "tests" / "fixtures" / "symnavi_page1.xls"
wb.save(str(out))
print(out, out.stat().st_size)
