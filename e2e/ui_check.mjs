// 画面を実際に操作して確かめる（GitHub Actions の Windows で流す。開発機の Linux でも動く）。
//
//   node e2e/ui_check.mjs --exe <exe> --home <データの場所の写し> --mode browser|desktop --expect <expected_month.json>
//
// 見本のデータ（受領ブック 987 件を --import-workbook で取り込んだもの）で、次を通す:
//   開く → 帯の表示 → 月の集計の数字が前の版と同じ（compare_versions.mjs が前の版で書いたもの）→ ほかの画面を順に開く →
//   条件表を変える（未保存: --status は busy、--stop は 3 で止まらない）→ 保存（--stop が止めてよくなる）→
//   テーマを変えて開き直しても残る → 2 つ目の起動は前のものを使う → 「終了」ボタンで終わる
// ブラウザ版は Edge（Windows）か Chromium、デスクトップ版は WebView2 にデバッグ用の口を開けて操作する。
import { spawn, spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import readline from "node:readline";

const require = createRequire(import.meta.url);
const pw = (() => {
  for (const name of ["playwright-core", "playwright"]) {
    try { return require(name); } catch { /* 次 */ }
  }
  throw new Error("playwright-core が見つかりません（npm install playwright-core）");
})();

const arg = (k, d) => { const i = process.argv.indexOf(`--${k}`); return i > 0 ? process.argv[i + 1] : d; };
const EXE = arg("exe");
const HOME = arg("home");
const MODE = arg("mode", "browser");
const EXPECT = JSON.parse(readFileSync(arg("expect"), "utf8"));
const CDP_PORT = 9333;
const env = { ...process.env, ACTUALS_DASHBOARD_HOME: HOME, ACTUALS_TOOL_CONFIG: "{DATA}/config", ACTUALS_NO_DIALOG: "1" };
delete env.LAUNCHER_CONTRACT_TEST_BUSY;

const results = [];
function check(name, ok, detail = "") {
  results.push({ name, ok: Boolean(ok), detail });
  console.log(`${ok ? "[OK]" : "[NG]"} ${MODE} ${name}${detail ? " — " + detail : ""}`);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function once(args) {
  const r = spawnSync(EXE, args, { env, encoding: "utf8", timeout: 60000 });
  return { out: (r.stdout || "").trim(), code: r.status };
}

function start(args, extraEnv = {}) {
  const child = spawn(EXE, args, { env: { ...env, ...extraEnv }, stdio: ["ignore", "pipe", "ignore"] });
  const lines = [];
  const waiters = [];
  readline.createInterface({ input: child.stdout }).on("line", (l) => {
    lines.push(l);
    while (waiters.length) waiters.shift()();
  });
  child.exitCode0 = new Promise((r) => child.on("exit", (c) => r(c)));
  child.event = async (ms = 60000) => {
    const t0 = Date.now();
    while (!lines.length) {
      if (Date.now() - t0 > ms) throw new Error("起動の知らせが来ません");
      await new Promise((r) => { waiters.push(r); setTimeout(r, 500); });
    }
    return JSON.parse(lines.shift());
  };
  return child;
}

async function exited(child, ms) {
  return Promise.race([child.exitCode0.then((c) => ({ code: c })), sleep(ms).then(() => null)]);
}

async function openPage() {
  if (MODE === "browser") {
    const tool = start(["--browser", "--launcher-protocol", "1"]);
    const ev = await tool.event();
    const browser = await (process.platform === "win32" ? pw.chromium.launch({ channel: "msedge" }) : pw.chromium.launch());
    const page = await browser.newPage();
    await page.goto(ev.url);
    return { tool, ev, browser, page };
  }
  const tool = start(["--launcher-protocol", "1"], { WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${CDP_PORT}` });
  const ev = await tool.event();
  let browser = null;
  for (let i = 0; i < 60 && !browser; i++) {
    try { browser = await pw.chromium.connectOverCDP(`http://127.0.0.1:${CDP_PORT}`); } catch { await sleep(500); }
  }
  if (!browser) throw new Error("窓の画面に接続できません");
  let page = null;
  for (let i = 0; i < 60 && !page; i++) {
    page = browser.contexts().flatMap((c) => c.pages()).find((p) => p.url().includes("app.localhost")) || null;
    if (!page) await sleep(500);
  }
  if (!page) throw new Error("窓の画面が見つかりません");
  return { tool, ev, browser, page };
}

const apiGet = (page, path) => page.evaluate(async (p) => {
  const t = document.querySelector('meta[name="app-token"]').content;
  const r = await fetch(p, { headers: { "X-Tool-Token": t } });
  return r.json();
}, path);

async function confirmYes(page) {
  const yes = page.locator('#askbox [data-answer="yes"], .askbox [data-answer="yes"]').first();
  await yes.waitFor({ state: "visible", timeout: 10000 });
  await yes.click();
}

async function main() {
  const { tool, ev, browser, page } = await openPage();
  current = tool;
  check("起動の知らせ", ev.event === "ready" && ev.mode === MODE && ev.app_id === "actuals-dashboard", JSON.stringify(ev));

  // 開く・帯の表示
  await page.waitForFunction(() => document.querySelector("#rb-month").textContent !== "—", null, { timeout: 30000 });
  const month = await page.textContent("#rb-month");
  const data = await page.textContent("#rb-data");
  check("開く: 帯に集計月と取り込み件数", month === "2022年6月" && data.includes("987件"), `${month} / ${data}`);

  // 月の集計: 前の版と同じ（画面が読んだ API と、表に出た数字の両方）
  await page.waitForSelector('tr[data-sel="1"]', { timeout: 30000 });
  const m = await apiGet(page, "/api/month?y=2022&m=6&cal=genba&sel=all");
  let diff = 0;
  for (let g = 0; g < Math.max(m.groups.length, EXPECT.groups.length); g++) {
    const a = m.groups[g] || {}, b = EXPECT.groups[g] || {};
    if (JSON.stringify([a.name, a.weight, a.count, a.hits]) !== JSON.stringify([b.name, b.weight, b.count, b.hits])) diff++;
  }
  check("表示: 月の集計（グループ × 日）が前の版と同じ", diff === 0 && m.groups.length === EXPECT.groups.length, `差のあるグループ ${diff}`);
  const fmt = (x) => new Intl.NumberFormat("ja-JP", { maximumFractionDigits: 1 }).format(x); // 画面と同じ書き方（util.js の kg）
  let rowsOk = 0;
  for (const g of EXPECT.groups.filter((x) => x.weight_total).slice(0, 15)) {
    const row = (await page.textContent(`tr[data-sel="${g.no}"]`)) || "";
    if (row.includes(g.name) && row.includes(fmt(g.weight_total))) rowsOk++;
  }
  const named = EXPECT.groups.filter((x) => x.weight_total).slice(0, 15).length;
  check("表示: 月の集計の表に、前の版と同じ重量が出る", rowsOk === named && named > 0, `${rowsOk} / ${named} 行`);

  // ほかの画面を順に開く（エラーが出ない）
  for (const view of ["year", "review", "data", "settings", "master", "month"]) {
    await page.click(`#rail a[data-view="${view}"]`);
    await sleep(300);
    await page.waitForFunction(() => !document.querySelector("#busyband") || document.querySelector("#busyband").hidden, null, { timeout: 30000 });
    await sleep(500);
    const problems = await page.locator("#main .problems").count();
    const filled = (await page.textContent("#main")).trim().length;
    check(`画面: ${view}`, problems === 0 && filled > 0, problems ? await page.textContent("#main .problems") : "");
  }

  // 保存: 条件表を変える → 未保存は止めない → 保存したら止めてよい
  await page.click('#rail a[data-view="master"]');
  await page.waitForSelector("#eName", { timeout: 30000 });
  const oldName = await page.inputValue("#eName");
  await page.fill("#eName", oldName + "（試）");
  await page.dispatchEvent("#eName", "change");
  await sleep(1500);
  const st1 = once(["--status"]);
  check("未保存: --status は busy", st1.code === 0 && JSON.parse(st1.out).state === "busy", st1.out);
  const sp1 = once(["--stop"]);
  check("未保存: --stop は 3 で止めない", sp1.code === 3 && (await exited(tool, 1500)) === null, sp1.out);
  await page.click("#saveCond");
  await confirmYes(page);
  await page.waitForSelector(".toast", { timeout: 15000 });
  await sleep(1500);
  const conds = await apiGet(page, "/api/conditions?y=2022&m=6&cal=genba");
  const saved = JSON.stringify(conds).includes(oldName + "（試）");
  const st2 = once(["--status"]);
  check("保存: 条件表が保存され、--status は ready に戻る", saved && JSON.parse(st2.out).state === "ready", st2.out);

  // テーマ: 変えて開き直しても残る（ui.json）
  const before = await page.evaluate(() => document.documentElement.dataset.theme || "");
  await page.click("#themeToggle");
  await sleep(1000);
  const want = await page.evaluate(() => document.documentElement.dataset.theme);
  await page.reload();
  await page.waitForFunction(() => document.querySelector("#rb-month").textContent !== "—", null, { timeout: 30000 });
  const after = await page.evaluate(() => document.documentElement.dataset.theme);
  check("テーマ: 開き直しても残る", want && want !== before && after === want, `${before || "既定"} → ${want} → 開き直し ${after}`);

  // 2 つ目の起動: 前のものを使う
  const second = start(MODE === "browser" ? ["--browser", "--launcher-protocol", "1"] : ["--launcher-protocol", "1"]);
  const ev2 = await second.event();
  const end2 = await exited(second, 15000);
  check("二重起動: 2 つ目は前のものを使って終わる", ev2.reused === true && ev2.pid === ev.pid && end2 && end2.code === 0, JSON.stringify(ev2));
  if (MODE === "desktop") {
    const other = start(["--browser", "--launcher-protocol", "1"]);
    const e3 = await other.event();
    check("二重起動: デスクトップ版の間はブラウザ版が起動しない", e3.event === "error" && e3.code === "already_running_other_mode", JSON.stringify(e3));
    await exited(other, 15000);
  }

  // 停止: 「終了」ボタン
  await page.click("#quit");
  await confirmYes(page);
  const end = await exited(tool, 30000);
  check("停止: 「終了」ボタンで終わる", end !== null, end ? `終了コード ${end.code}` : "終わらない");
  const st3 = once(["--status"]);
  check("停止: 終わったあと --status は 1", st3.code === 1, st3.out);
  try { await browser.close(); } catch { /* 窓ごと終わった */ }
  if (end === null) tool.kill();
}

let current = null;
try {
  await main();
} catch (e) {
  check("最後まで通す", false, String(e && e.stack || e));
}
if (current && current.exitCode === null) current.kill(); // 途中で落ちても、起動した物を残さない
const ng = results.filter((r) => !r.ok).length;
console.log(`${MODE}: 合格 ${results.length - ng} / 不合格 ${ng}`);
process.exit(ng ? 1 : 0);
