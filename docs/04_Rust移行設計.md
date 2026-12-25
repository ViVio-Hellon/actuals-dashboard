# 倉入実績集計 Python → Rust 全面移行の設計（2026-12-25）

全体像のページ: このファイルと同じ内容を claude.ai のアーティファクトにも置いた。

## 結論

- 全面移行は可能。最終成果物は **Rust でコンパイルした `倉入実績集計.exe` 1 つ**。Python・Flask（このツールはもともと Flask ではなく
  Python 標準ライブラリの http.server）への依存は残さない。
- 画面（HTML / CSS / JavaScript 4,010 行）はそのまま使う。判定・集計は旧 VBA と同じ結果のまま（受領ブックの照合試験を Rust に移して守る）。
- SQLite（actuals_master.sqlite3・actuals_history.sqlite3・条件表の出力）・settings.json・credentials.json・ログ・web.lock は**同じ形**で読み書きする。
  移行のためにデータを作り直さない。
- 5 段階で進め、各段階で Python 版と Rust 版を同じ入力で動かして結果を突き合わせる。最後の段階で Python を消す。

## 調査結果（いまの Python）

本番のコード 約 8,700 行・試験 約 2,500 行（129 件）。使っているのは Python 標準ライブラリだけ（追加パッケージなし）。

| 機能 | いまの Python | Rust での置き場所 | 使う部品（exe に組み込む） | 確かめ方 |
|---|---|---|---|---|
| VBA 互換（Val・Format の四捨五入・Variant の比較・Excel 貼付けの型） | vba_compat.py | core::vba | rust_decimal | 試験 27 件を移す＋境界値を足す |
| 条件表（15 行・見る順番・足した列・初期値＝設備仕様） | conditions.py | core::conditions | serde | 同上 |
| 判定（グループ・VC 優先・除外・同時VC・経過） | engine.py | core::engine | — | 受領ブック 987 件の照合 |
| 集計（月・年・明細・直別・HIT） | aggregate.py | core::aggregate | — | 月集計 434 セル・明細 210 行・直別 93 組の照合 |
| グラフの描画計画（直の色・積み上げ・年のグループ別） | charts.py | core::charts | — | 計画（JSON）を Python 版と同じに |
| 共有 SQLite（ロックファイル・差し替え・控え・届かない時） | sharedfile.py | store::shared | rusqlite（bundled） | 2 台同時保存・古いロック・控えの試験 |
| 条件表・手動訂正・蓄積 | stores.py | store::{master,history} | rusqlite | 既存ファイルをそのまま読む試験 |
| 設定・ログイン（ツールのフォルダ・全 PC 共通） | settings.py・credentials.py | app::settings | serde_json | 前の版のファイルを読む試験 |
| パスの確認 | paths_check.py | app::paths | — | 試験を移す |
| ログ（all-tools の決まり・処理時間・エラー番号） | logsetup.py | app::log | chrono | 名前・置き場所・中身の試験を移す |
| 取り込み（xls・貼付け・.sqlite3・旧ブック xlsm） | source.py・xls_reader.py・xlsm.py | io::{xls,xlsm,paste} | calamine（xls / xlsx を読む） | 同じファイルを両方で読んで突き合わせ |
| CSV・条件表の出力（.sqlite3） | export.py・service.py | io::export | csv・rusqlite | 出力したファイルを突き合わせ |
| データ更新（SymNavi を起動・DDE・拡張 API・Excel 経由・中断・子の後片付け） | symnavi/*（約 2,500 行）・rne_runner.py | symnavi::* | windows（Win32 の DDE・プロセス・窓） | Windows の CI と実機 |
| 画面の API（31 本） | web/server.py | web::routes | axum・tokio | 31 本すべてを両方に投げて応答を突き合わせ |
| デスクトップ版（ポートなし）・ブラウザ版・二重起動・同時に動かさない・stop | bridge.py・server.py・src-tauri | 1 つの exe | tauri・axum | exe を起動しての確認（いまの desktop_smoke を Rust に） |
| 照合ツール・正解データ作成 | tools/*.py | exe のサブコマンド | — | 同じ結果になるか |

外部とのつながり（Python ではないもの）: SymNavi.exe（DDE）、SymNaviA.dll（32 bit。いまは PowerShell の navi_api.ps1 から呼ぶ）、
Excel 経由の予備（VBScript を cscript で動かす）、エクスプローラー、taskkill。

## 移行後の形

```
倉入実績集計.exe（Rust 1 つ）
 ├─ ふだん: デスクトップ版（Tauri の窓。ポートを使わない）
 ├─ --browser: ブラウザ版（Axum が 127.0.0.1 で待ち受け、既定のブラウザで開く。予備）
 │     ↑ どちらも同じ Axum の Router（31 本の API・画面のファイル）を通る
 ├─ --stop: stop.bat の代わり
 ├─ core: VBA 互換・条件表・判定・集計・グラフ
 ├─ store: 共有 SQLite・条件表・手動訂正・蓄積
 ├─ io: xls / xlsm / 貼付け / .sqlite3 の取り込み・CSV と条件表の出力
 ├─ symnavi: SymNavi の起動・DDE（Win32）・拡張 API・Excel 経由（VBS は exe に埋め込み）
 └─ 画面（HTML / CSS / JS）は exe に埋め込む（いまのファイルのまま）
```

Start.vbs・start.bat・stop.bat は残し、中身を exe の呼び出しにする（Python を探さない）。

## 進め方（5 段階）

1. **core**: VBA 互換・条件表・判定・集計・グラフを Rust に。受領ブックの照合試験と境界値の試験を Rust で通す。
2. **store と app**: 共有 SQLite・設定・ログイン・ログ・パスの確認。いまの Python 版が作ったファイルをそのまま読ませて試す。
3. **web**: Axum で 31 本の API と画面。同じデータで Python 版と Rust 版の両方に全部の要求を投げ、応答を突き合わせる。
4. **io と symnavi**: 取り込み・出力・データ更新。Windows の CI で DDE とプロセスの後片付けまで試す。
5. **仕上げ**: Tauri を Rust の Router に直接つなぐ（bridge.py をやめる）。bat・vbs を exe 呼び出しに。Python を消す。
   GitHub Actions に「Python を外した Windows」で exe を起動して確かめる仕事を足す。最後に実機（Python の無い PC）で確かめていただく。

途中の段階では Python と Rust が両方ある（突き合わせのため）。最終成果物には残さない。

## 決めていただくこと

1. ブラウザ版: Axum が 127.0.0.1 のポートで待ち受ける（ブラウザで開くにはポートが要る）。デスクトップ版はポートなしのまま。
   → 1 つの exe で両方（おすすめ）か。
2. SymNavi の拡張 API（32 bit の SymNaviA.dll）: いまの PowerShell をそのまま exe に埋め込んで使う（おすすめ。実績のある手順を変えない）か、
   32 bit の小さな Rust の exe を別に作るか。Excel 経由の予備の VBScript も埋め込みで使う。
3. Parquet: いまは使っていないので入れない（使う場面が出たら足す）。

## 危ないところと対策

- VBA 互換の細かい動き（Val・四捨五入・空と 0・文字と数の比べ方）: Python 版の関数と Rust 版を同じ入力（受領ブック全件＋作った境界値）で突き合わせる。
- 共有フォルダの SQLite: 書き方（ロックファイル→手元で直す→差し替え）を同じにする。Python 版と Rust 版が同時に書かないよう web.lock を共通に。
- SymNavi: Linux では試せない。Windows の CI（SymNavi の代わりの小さな DDE サーバー）と実機で確かめる。
- exe の大きさ・起動の速さ: Tauri＋Axum で 10 MB 前後の見込み。
