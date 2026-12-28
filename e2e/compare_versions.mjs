// 前の版と新しい版を、同じデータで動かして結果を比べる（GitHub Actions の Windows で流す）。
//
//   node e2e/compare_versions.mjs --old <前の版の exe> --new <新しい版の exe> --home <前の版が作ったデータの場所> --out <dir>
//
// 1. 前の版（ブラウザ版）で画面の API を読む
// 2. 新しい版で、同じデータの場所の API を読む → 1 と同じこと（版の番号・起動ごとの番号だけ違ってよい）
// 3. <out>/expected_month.json に前の版の月の集計を書く（画面の確かめ ui_check.mjs が使う）
// 「--back」を付けると、新しい版が使ったあとのデータを前の版で開けることだけ確かめる（前の版に戻せる）
import { spawn, spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, existsSync, mkdirSync } from "node:fs";
import path from "node:path";

const arg = (k, d) => { const i = process.argv.indexOf(`--${k}`); return i > 0 ? process.argv[i + 1] : d; };
const OLD = arg("old");
const NEW = arg("new");
const HOME = arg("home");
const OUT = arg("out", ".");
const BACK = process.argv.includes("--back");
const env = { ...process.env, ACTUALS_DASHBOARD_HOME: HOME, ACTUALS_TOOL_CONFIG: "{DATA}/config", ACTUALS_NO_DIALOG: "1" };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export const PATHS = [
  "/api/state",
  "/api/month?y=2022&m=6&cal=genba&sel=all",
  "/api/month?y=2022&m=6&cal=taiyo&sel=all",
  "/api/month?y=2022&m=6&cal=genba&sel=1",
  "/api/year?fy=2022&cal=genba",
  "/api/review?y=2022&m=6&cal=genba",
  "/api/conditions?y=2022&m=6&cal=genba",
  "/api/history",
  "/api/settings",
  "/api/find?q=H1445E0",
];

/** ブラウザ版を起動して API を全部読み、止める */
async function read(exe) {
  const child = spawn(exe, ["--browser", "--no-browser"], { env, stdio: "ignore" });
  const info = path.join(HOME, "runtime", "server.json");
  let url = "";
  for (let i = 0; i < 120 && !url; i++) {
    await sleep(500);
    try {
      const j = JSON.parse(readFileSync(info, "utf8"));
      if (j.url && j.pid === child.pid) url = j.url;
    } catch { /* まだ */ }
  }
  if (!url) throw new Error(`${exe}: 起動しません`);
  const page = await (await fetch(url)).text();
  const token = (page.match(/name="app-token" content="([^"]+)"/) || [])[1];
  const out = {};
  for (const p of PATHS) {
    const r = await fetch(url.replace(/\/$/, "") + p, { headers: { "X-Tool-Token": token } });
    out[p] = { status: r.status, body: await r.json() };
  }
  spawnSync(exe, ["--stop"], { env, timeout: 60000 });
  await new Promise((r) => { if (child.exitCode !== null) r(); else child.on("exit", r); setTimeout(r, 20000); });
  return out;
}

/** 起動ごとに変わる値（版の番号・起動の番号・ログの名前の日付など）を外す */
function normalize(v) {
  if (Array.isArray(v)) return v.map(normalize);
  if (v && typeof v === "object") {
    const o = {};
    for (const [k, x] of Object.entries(v)) {
      if (["version", "instance", "elapsed", "log_file", "log_files", "updated"].includes(k)) continue;
      o[k] = normalize(x);
    }
    return o;
  }
  return v;
}

export function diffs(a, b, where = "", out = []) {
  if (out.length > 20) return out;
  const isObj = (x) => x !== null && typeof x === "object";
  if (!isObj(a) || !isObj(b) || Array.isArray(a) !== Array.isArray(b)) {
    if (JSON.stringify(a) !== JSON.stringify(b)) out.push(`${where}: 前の版=${JSON.stringify(a)} 新しい版=${JSON.stringify(b)}`);
    return out;
  }
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  for (const k of keys) diffs(a[k], b[k], `${where}/${k}`, out);
  return out;
}

let ng = 0;
const say = (ok, name, detail = "") => { if (!ok) ng++; console.log(`${ok ? "[OK]" : "[NG]"} ${name}${detail ? " — " + detail : ""}`); };

// 比べ方そのものの確かめ（差を見落とさない）
if (diffs({ a: [0, 1] }, { a: [0, 2] }).length !== 1 || diffs({ a: 0 }, { a: 5 }).length !== 1 || diffs({ a: 1 }, {}).length !== 1 || diffs({ a: [1] }, { a: [1] }).length !== 0) {
  console.log("[NG] 比べ方が差を見落とす");
  process.exit(1);
}

if (BACK) {
  const o = await read(OLD);
  const bad = Object.entries(o).filter(([, r]) => r.status !== 200).map(([p, r]) => `${p} → ${r.status}`);
  say(bad.length === 0, "前の版に戻す: 新しい版が使ったデータを、前の版がそのまま開いて読める", bad.join(" / "));
  say(o["/api/state"].body.history.lots === 987, "前の版に戻す: 取り込んだ 987 件が見える", String(o["/api/state"].body.history.lots));
} else {
  const o = await read(OLD);
  const n = await read(NEW);
  for (const p of PATHS) {
    const d = diffs(normalize(o[p]), normalize(n[p]));
    say(o[p].status === 200 && d.length === 0, `同じデータで前の版と同じ: ${p}`, d.slice(0, 5).join(" / "));
  }
  if (!existsSync(OUT)) mkdirSync(OUT, { recursive: true });
  writeFileSync(path.join(OUT, "expected_month.json"), JSON.stringify(o["/api/month?y=2022&m=6&cal=genba&sel=all"].body));
}
console.log(`前の版との比べ: 不合格 ${ng}`);
process.exit(ng ? 1 : 0);
