# 移行前の Python 版の出力（照合の正解）

このフォルダの JSON は、移行前の Python 版（標準ライブラリだけの版）が、同じ入力に対して出した結果です。
Rust 版の試験（`core_vs_python.rs`・`io_cases.rs`・`store_cases.rs`・`service_cases.rs`・`symnavi_cases.rs`）が、
Rust 版の結果をこれと 1 件ずつ突き合わせます。

- 作ったのは `tools/dump_reference.py`（Python 版）。Python 版はコミット `428b57c` を最後にリポジトリから取り除いたので、
  作り直す時はそのコミットを取り出して `python tools/dump_reference.py` を実行する。
- Python 版が残っていた間は、GitHub Actions の Windows で毎回作り直し、ここに入れたものと差が無いことを確かめていた
  （Windows と Linux で同じ内容になることも確認済み）。
- 中身を手で直さない。Rust 版の動きを変えた時に差が出たら、それは移行前と動きが変わったということ。
