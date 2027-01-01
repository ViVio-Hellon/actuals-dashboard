/*
  api.js — サーバとのやりとり（python-web-tools の api.js と同じ約束）

  JS が持つのは「呼ぶ」「受け取ったものを描く」だけ。業務の判断と文言はサーバが持つ。
  断りは {"error": {"code", "message"}}。message をそのまま画面に出す。
*/

const TOKEN = document.querySelector('meta[name="app-token"]').content;

/*
  画面の番号。読み込むたびに新しくする（再読み込み・「戻る」で戻った画面は新しい画面）。
  サーバは閉じた番号を二度と数えないので、閉じたあとに届いた合図で「まだ開いている」と間違えない。
  sessionStorage には置かない（タブを複製すると同じ番号になり、片方を閉じただけで両方閉じたことになる）。
*/
const newId = () => Math.random().toString(36).slice(2, 12) + Date.now().toString(36);
let page = newId();
let closed = false;

export class ApiError extends Error {
  constructor(status, body) {
    const info = (body && body.error) || {};
    super(info.message || `通信に失敗しました (HTTP ${status})`);
    this.name = "ApiError";
    this.status = status;
    this.code = info.code || "";
    this.body = body;
  }
}

let busyCount = 0;
function busy(on, text) {
  const band = document.getElementById("busyband");
  busyCount += on ? 1 : -1;
  if (!band) return;
  if (busyCount > 0 && text) document.getElementById("busylines").textContent = text;
  band.hidden = busyCount <= 0;
}

async function request(path, options = {}, waitText = "") {
  let timer = null;
  let shown = false;
  if (waitText) timer = setTimeout(() => { shown = true; busy(true, waitText); }, 250);   // 速く返るものには出さない
  try {
    const res = await fetch(path, {
      ...options,
      cache: "no-store",
      headers: {
        "X-Tool-Token": TOKEN,
        "X-Tab-Id": page,
        ...signalHeaders(),
        ...(typeof options.body === "string" ? { "Content-Type": "application/json" } : {}),
        ...(options.headers || {}),
      },
    });
    let body = null;
    if ((res.headers.get("Content-Type") || "").includes("application/json")) body = await res.json();
    if (!res.ok) throw new ApiError(res.status, body);
    return body;
  } finally {
    if (timer) clearTimeout(timer);
    if (shown) busy(false);
  }
}

/*
  画面の合図（連携契約）: 保存していない変更があるか・表に出ているか。毎回の要求に付け、変わった時はすぐ知らせる。
  サーバはこれで「--stop に処理中と答える」「閉じた画面を見切る（表の画面は 3 分、裏の画面は 12 時間）」を決める。
*/
let dirtyNow = false;
function signalHeaders() {
  return { "X-Tab-Dirty": dirtyNow ? "1" : "0", "X-Tab-Hidden": document.visibilityState === "hidden" ? "1" : "0" };
}
function signal() {
  if (closed) return;   // 閉じたあとの「裏に回った」は知らせない
  fetch("/api/client/state", {
    method: "POST", cache: "no-store", body: "{}",
    headers: { "X-Tool-Token": TOKEN, "X-Tab-Id": page, "Content-Type": "application/json", ...signalHeaders() },
  }).catch(() => { /* 知らせられなくても画面は動く */ });
}
export function setDirty(v) {
  v = Boolean(v);
  if (v === dirtyNow) return;
  dirtyNow = v;
  signal();
}
document.addEventListener("visibilitychange", signal);
window.addEventListener("pagehide", () => {
  closed = true;
  try { navigator.sendBeacon("/api/bye", JSON.stringify({ token: TOKEN, tab: page })); } catch { /* 閉じる時なので無視 */ }
});
window.addEventListener("pageshow", (e) => {
  if (!e.persisted) return;
  // ブラウザが取っておいた画面に「戻る」で戻った: 新しい画面として数え直す
  page = newId();
  closed = false;
  signal();
});

export function qs(params) {
  return Object.entries(params).filter(([, v]) => v !== undefined && v !== null && v !== "")
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`).join("&");
}

export const api = {
  get: (path, wait) => request(path, {}, wait),
  post: (path, data, wait) => request(path, { method: "POST", body: JSON.stringify(data ?? {}) }, wait),
  postBytes: (path, bytes, wait) => request(path, {
    method: "POST", body: bytes, headers: { "Content-Type": "application/octet-stream" } }, wait),
  token: TOKEN,
};
