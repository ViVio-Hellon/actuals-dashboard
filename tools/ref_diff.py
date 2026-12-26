"""正解ファイル（tests/reference）の作り直しで差が出た時、どこが違うかを短く出す（CI の調べ用）。

    python tools/ref_diff.py  … 作業中のファイルと、コミット済みのファイルを JSON として比べる
"""
import json
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REF = "crates/actuals/tests/reference"


def walk(a, b, at, out):
    if len(out) >= 40:
        return
    if type(a) is not type(b):
        out.append(f"{at}: {str(a)[:300]!r} → {str(b)[:300]!r}")
    elif isinstance(a, dict):
        for k in list(dict.fromkeys(list(a) + list(b))):
            if k not in a or k not in b:
                out.append(f"{at}.{k}: {'無い' if k not in a else '有る'} → {'無い' if k not in b else '有る'}")
            else:
                walk(a[k], b[k], f"{at}.{k}", out)
    elif isinstance(a, list):
        if len(a) != len(b):
            out.append(f"{at}: 長さ {len(a)} → {len(b)}")
        for i, (x, y) in enumerate(zip(a, b)):
            walk(x, y, f"{at}[{i}]", out)
    elif a != b:
        out.append(f"{at}: {str(a)[:300]!r} → {str(b)[:300]!r}")


def main():
    names = subprocess.run(["git", "diff", "--name-only", "--", REF], cwd=ROOT, capture_output=True, text=True).stdout.split()
    for n in names:
        old = subprocess.run(["git", "show", f"HEAD:{n}"], cwd=ROOT, capture_output=True).stdout
        new = (ROOT / n).read_bytes()
        print(f"== {n}")
        try:
            out = []
            walk(json.loads(old), json.loads(new), "$", out)
            print("\n".join(out) or "（JSON としては同じ。改行・空白の差）")
        except ValueError:
            print("（JSON でない）", len(old), "→", len(new), "バイト")
    return 0


if __name__ == "__main__":
    sys.exit(main())
