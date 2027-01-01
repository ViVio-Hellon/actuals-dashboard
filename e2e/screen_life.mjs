// 画面を裏に回す・休ませる・閉じる・戻すで、ツールが正しく残る／終わるか（連携契約 v1 §10）。
// 本物の Edge をそのまま起こし（自動操作用の起こし方では、裏のタブも「表」のままになる）、DevTools の口で見る。
//
//   node e2e/screen_life.mjs --exe <exe> --home <データの場所の写し> --work <作業の場所> [--only 裏,閉じる,2つ,窓] [--hide-sec 310]
//
// 待つ長さはツールの値のまま（閉じる 2 分・表 3 分・裏 12 時間）。場面ごとに別のデータの写しを使い、同時に進める。
import { spawn, spawnSync, execFile } from "node:child_process";
import { cpSync, existsSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import path from "node:path";
import readline from "node:readline";

const arg = (k, d) => { const i = process.argv.indexOf(`--${k}`); return i > 0 ? process.argv[i + 1] : d; };
const EXE = arg("exe"), HOME = arg("home"), WORK = arg("work");
const WIN = process.platform === "win32";
const HIDE_SEC = Number(arg("hide-sec", "310"));          // 裏で休ませる長さ（5 分より長く）
const ONLY = (arg("only", "裏,閉じる,2つ") + (WIN && !arg("only") ? ",窓" : "")).split(",");
const CLOSE_SEC = 120, CLOSE_MAX = CLOSE_SEC + 45;        // 閉じてから終わるまで（見回り 15 秒 + 終わる手続き）

const results = [];
function check(name, ok, detail = "") {
  results.push(Boolean(ok));
  console.log(`${ok ? "[OK]" : "[NG]"} ${name}${detail ? " — " + detail : ""}`);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const secs = (t0) => Math.round((Date.now() - t0) / 1000);
const freePort = () => new Promise((r) => { const s = createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => r(p)); }); });
const started = new Set();

// ---------------------------------------------------------------- ツール
class Tool {
  constructor(name, args) {
    this.home = path.join(WORK, `life-${name}`);
    rmSync(this.home, { recursive: true, force: true });
    cpSync(HOME, this.home, { recursive: true });
    rmSync(path.join(this.home, "runtime"), { recursive: true, force: true });
    this.env = { ...process.env, ACTUALS_DASHBOARD_HOME: this.home, ACTUALS_TOOL_CONFIG: "{DATA}/config", ACTUALS_NO_DIALOG: "1" };
    this.args = [...args, "--launcher-protocol", "1"];
  }
  start() {
    this.p = spawn(EXE, this.args, { env: this.env, stdio: ["ignore", "pipe", "ignore"] });
    started.add(this.p);
    this.ended = null;
    this.p.on("exit", (code) => { this.ended = { code, at: Date.now() }; });
    this.ready = new Promise((ok, ng) => {
      readline.createInterface({ input: this.p.stdout }).once("line", (l) => ok(JSON.parse(l)));
      setTimeout(() => ng(new Error("起動の知らせが来ません")), 60000).unref();
    });
    this.ready.catch(() => {});
    return this;
  }
  once(...args) {
    return new Promise((r) => execFile(EXE, args, { env: this.env, timeout: 70000 }, (e, out) => r({ code: e ? e.code : 0, out: String(out).trim() })));
  }
  /** 終わるまでの秒（sec 秒で終わらなければ null） */
  async gone(sec) {
    const t0 = Date.now();
    while (Date.now() - t0 < sec * 1000) {
      if (this.ended) return Math.round((this.ended.at - t0) / 1000);
      await sleep(500);
    }
    return null;
  }
  state() { try { return JSON.parse(readFileSync(path.join(this.home, "runtime", "state.json"), "utf8")); } catch { return null; } }
  kill() { if (this.p && !this.ended) this.p.kill(); }
}

// ---------------------------------------------------------------- Edge
function edgePath() {
  if (!WIN) return "/opt/pw-browsers/chromium";
  for (const base of [process.env["ProgramFiles(x86)"], process.env.ProgramFiles]) {
    const p = base && path.join(base, "Microsoft", "Edge", "Application", "msedge.exe");
    if (p && existsSync(p)) return p;
  }
  throw new Error("Edge がありません");
}

class Session {
  static async open(url) {
    const s = new Session();
    s.ws = new WebSocket(url);
    s.n = 0;
    s.wait = new Map();
    s.ws.onmessage = (e) => { const m = JSON.parse(e.data); const w = s.wait.get(m.id); if (w) { s.wait.delete(m.id); m.error ? w[1](new Error(JSON.stringify(m.error))) : w[0](m.result); } };
    await new Promise((ok, ng) => { s.ws.onopen = ok; s.ws.onerror = () => ng(new Error("DevTools につながりません")); });
    return s;
  }
  call(method, params = {}) {
    return new Promise((ok, ng) => {
      const id = ++this.n;
      this.wait.set(id, [ok, ng]);
      setTimeout(() => { if (this.wait.delete(id)) ng(new Error(`${method} が返りません`)); }, 20000).unref();
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async js(expression) {
    const r = await this.call("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails).slice(0, 300));
    return r.result.value;
  }
  close() { this.ws.close(); }
}

class Edge {
  static async open(name, url) {
    const e = new Edge();
    e.url = url;
    const port = await freePort();
    const dir = path.join(WORK, `edge-${name}`);
    rmSync(dir, { recursive: true, force: true });
    e.p = spawn(edgePath(), [`--remote-debugging-port=${port}`, "--remote-allow-origins=*", `--user-data-dir=${dir}`, "--no-first-run", "--no-default-browser-check",
      ...(WIN ? [] : ["--headless=new", "--no-sandbox"]), url], { stdio: "ignore" });
    started.add(e.p);
    e.base = `http://127.0.0.1:${port}`;
    await e.page();
    return e;
  }
  async get(p, method = "GET") { const t = await (await fetch(this.base + p, { method })).text(); try { return JSON.parse(t); } catch { return t; } }
  async pages() { return (await this.get("/json/list")).filter((t) => t.type === "page" && t.url.startsWith(this.url)); }
  async page() {
    for (let i = 0; i < 120; i++) {
      try { const p = (await this.pages())[0]; if (p) return p; } catch { /* まだ開いていない */ }
      await sleep(500);
    }
    throw new Error("画面が開きません");
  }
  async on(page, f) { const s = await Session.open(page.webSocketDebuggerUrl); try { return await f(s); } finally { s.close(); } }
  /** 画面が読み終わるまで待つ */
  async loaded(page) {
    for (let i = 0; i < 60; i++) {
      try { if (await this.on(page, (s) => s.js('document.readyState === "complete" && !!document.querySelector("#rb-month") && document.querySelector("#rb-month").textContent !== "—"'))) return true; } catch { /* 切り替わりの途中 */ }
      await sleep(500);
    }
    return false;
  }
  async newTab(url) { return this.get(`/json/new?${encodeURIComponent(url)}`, "PUT"); }
  /** 窓を × で閉じる */
  async closeWindow() {
    if (WIN) {
      const r = ps(`$p = Get-Process -Id ${this.p.pid}; if ($p.MainWindowHandle -eq 0) { 'nowindow' } else { $p.CloseMainWindow() }`);
      if (!/true/i.test(r)) throw new Error(`Edge の窓を閉じられません: ${r}`);
    } else for (const p of await this.pages()) await this.get(`/json/close/${p.id}`);
  }
  kill() { if (WIN) spawnSync("taskkill", ["/pid", String(this.p.pid), "/t", "/f"]); else this.p.kill(); }
}

const ps = (cmd) => spawnSync("powershell", ["-NoProfile", "-Command", cmd], { encoding: "utf8" }).stdout.trim();

// 画面が生きていて、操作できる（通信でき、左のメニューを押すと画面が替わる）
const USE = `(async () => {
  const t = document.querySelector('meta[name="app-token"]').content;
  const http = (await fetch("/api/state", { headers: { "X-Tool-Token": t }, cache: "no-store" })).status;
  document.querySelector('#rail a[data-view="data"]').click();
  await new Promise(r => setTimeout(r, 2500));
  return { visible: document.visibilityState, http, view: location.hash, problems: document.querySelectorAll("#main .problems").length,
           filled: document.querySelector("#main").textContent.trim().length > 0 };
})()`;

// ---------------------------------------------------------------- 場面
async function hidden() {
  const t = new Tool("hidden", ["--browser"]).start();
  const ev = await t.ready;
  const e = await Edge.open("hidden", ev.url);
  try {
    const page = await e.page();
    check("裏: 画面が開く", await e.loaded(page));
    const other = await e.newTab("about:blank");
    await e.get(`/json/activate/${other.id}`);
    await sleep(3000);
    check("裏: タブが裏に回った（前提）", await e.on(page, (s) => s.js("document.visibilityState")) === "hidden");
    await e.on(page, async (s) => {
      // ブラウザがタブを休ませた形（画面の処理が全部止まり、合図がまったく来ない）
      await s.call("Page.setWebLifecycleState", { state: "frozen" });
      const sec = await t.gone(HIDE_SEC);
      const st = await t.once("--status");
      check(`裏: 休ませて ${HIDE_SEC} 秒たっても終わらない`, sec === null && st.code === 0, sec === null ? st.out : `${sec} 秒で終わった`);
      await s.call("Page.setWebLifecycleState", { state: "active" });
    });
    await e.get(`/json/activate/${page.id}`);
    await sleep(2000);
    const u = await e.on(page, (s) => s.js(USE));
    check("裏: 表に戻したら、そのまま使える", u.visible === "visible" && u.http === 200 && u.view.includes("data") && u.problems === 0 && u.filled, JSON.stringify(u));
    const stop = await t.once("--stop");
    check("裏: 戻したあと、ふつうに止められる", stop.code === 0, stop.out);
  } finally { e.kill(); t.kill(); }
}

async function closed() {
  const t = new Tool("closed", ["--browser"]).start();
  const ev = await t.ready;
  const e = await Edge.open("closed", ev.url);
  try {
    check("閉じる: 画面が開く", await e.loaded(await e.page()));
    await sleep(3000);
    await e.closeWindow();
    const sec = await t.gone(CLOSE_MAX);
    check(`閉じる: × で閉じたら、決めた ${CLOSE_SEC} 秒ほどで終わる`, sec !== null && sec >= CLOSE_SEC - 5 && t.ended.code === 0, sec === null ? `${CLOSE_MAX} 秒で終わらない` : `${sec} 秒`);
  } finally { e.kill(); t.kill(); }
}

async function two() {
  const t = new Tool("two", ["--browser"]).start();
  const ev = await t.ready;
  const e = await Edge.open("two", ev.url);
  try {
    const a = await e.page();
    await e.loaded(a);
    const b = await e.newTab(ev.url);
    check("2つ: 同じ画面を 2 つ開く", await e.loaded(b) && (await e.pages()).length === 2);
    // 残す方は「ほかへ移る → 戻る」と再読み込みを通す（本当に戻ってきた画面は、開いていると数える）
    await e.on(b, async (s) => { await s.call("Page.navigate", { url: "about:blank" }); await sleep(1500); });
    await e.on(b, async (s) => { await s.js("history.back()"); });
    const back = await e.loaded(b);
    await e.on(b, (s) => s.call("Page.reload"));
    await sleep(1500);
    check("2つ: 戻る・再読み込みのあとも開ける", back && await e.loaded(b));
    await e.get(`/json/close/${a.id}`);
    const early = await t.gone(CLOSE_MAX);
    check(`2つ: 1 つだけ閉じても終わらない（${CLOSE_MAX} 秒）`, early === null, early === null ? "" : `${early} 秒で終わった`);
    await e.closeWindow();
    const sec = await t.gone(CLOSE_MAX);
    check("2つ: 残りも閉じたら、決めた秒数で終わる", sec !== null && sec >= CLOSE_SEC - 5, sec === null ? "終わらない" : `${sec} 秒`);
  } finally { e.kill(); t.kill(); }
}

/** デスクトップ版: 起動した直後・最小化から戻した直後に止める（窓は同時に 1 つだけなので順に） */
async function desktop() {
  let t = new Tool("win-early", []);
  const stopped = async (name) => {
    const t0 = Date.now();
    const r = await t.once("--stop");
    const used = secs(t0);
    check(name, r.code === 0 && used <= 20 && (await t.gone(10)) !== null, `${r.code} / ${used} 秒 / ${r.out}`);
    t.kill();
  };
  t.start();
  for (let i = 0; i < 300 && !t.state(); i++) await sleep(50);
  check("窓: 準備の前に止める（前提: まだ準備中）", t.state()?.state === "starting", t.state()?.state);
  await stopped("窓: 起動の途中で止められる");
  t = new Tool("win-ready", []).start();
  await t.ready;
  await stopped("窓: 起動した直後に止められる");

  t = new Tool("win-min", []).start();
  await t.ready;
  await sleep(5000);
  // 窓の番号は最初に取ったものを使い続ける（最小化の間に取り直すと、見えない別の窓を指すことがある）
  const [hwnd, title] = ps(`[Console]::OutputEncoding = [Text.Encoding]::UTF8; $p = Get-Process -Id ${t.p.pid}; "$($p.MainWindowHandle)|$($p.MainWindowTitle)"`).split("|");
  check("窓: ツールの窓をつかんだ（前提）", Number(hwnd) > 0 && title === "倉入実績集計", `${hwnd} ${title}`);
  const show = (n) => ps(`$t = Add-Type -PassThru -Name W -Namespace U -MemberDefinition '[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int n); [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h); [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);'; $h = [IntPtr]${hwnd}; [void]$t::ShowWindow($h, ${n}); Start-Sleep -Milliseconds 300; "$($t::IsIconic($h)) $($t::IsWindowVisible($h))"`);
  const min = show(6);
  check("窓: 最小化した（前提）", min === "True True", min);
  const gone = await t.gone(200); // 表の画面を見切る 3 分より長く
  check("窓: 最小化して 200 秒置いても終わらない", gone === null);
  const back = show(9);
  check("窓: 戻した（前提）", back === "False True", back);
  await stopped("窓: 戻した直後に止められる");
}

const scenes = { 裏: hidden, 閉じる: closed, "2つ": two, 窓: desktop };
await Promise.all(ONLY.map(async (k) => {
  try { await scenes[k](); } catch (e) { check(`${k}: 最後まで通す`, false, String(e && e.stack || e)); }
}));
for (const p of started) if (p.exitCode === null) p.kill();
const ng = results.filter((x) => !x).length;
console.log(`画面の裏・閉じる・戻す: 合格 ${results.length - ng} / 不合格 ${ng}`);
process.exit(ng ? 1 : 0);
