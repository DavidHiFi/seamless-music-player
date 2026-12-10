"use strict";
/* Seamless Music Player UI. No framework, no bundler.
   Talks to the Rust backend only through the IPC contract in SPEC.md:
   window.ipc.postMessage(JSON.stringify({id, cmd, args})), replies on
   window.__smp.reply(id, ok, data), pushes on window.__smp.event(name, payload). */

/* ---------- tiny helpers ---------- */
const $ = (sel) => document.querySelector(sel);
const esc = (s) => String(s == null ? "" : s)
  .replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
  .replace(/"/g, "&quot;").replace(/'/g, "&#39;");
const el = (tag, cls, html) => {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (html != null) n.innerHTML = html;
  return n;
};
const fmtTime = (s) => {
  if (!isFinite(s) || s < 0) s = 0;
  s = Math.round(s);
  const m = Math.floor(s / 60), h = Math.floor(m / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m % 60).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
};
const fmtCount = (n) => (n == null ? "" : n.toLocaleString("en-GB"));
const fmtPlays = (n) => (n >= 1000 ? (n / 1000).toFixed(n >= 10000 ? 0 : 1) + "k" : String(n ?? 0));

/* ---------- icons: no emoji, line style, currentColor ---------- */
const ICONS = {
  home: '<path d="M3 10.5 12 3l9 7.5"/><path d="M5.5 9.5V20h13V9.5"/>',
  artists: '<circle cx="9" cy="8" r="3.2"/><path d="M3.5 19c.6-3 2.8-4.6 5.5-4.6S13.9 16 14.5 19"/><circle cx="16.5" cy="9.5" r="2.4"/><path d="M15.5 14.7c2.6.1 4.4 1.5 5 4.3"/>',
  genres: '<circle cx="6.5" cy="17.5" r="2.5"/><circle cx="17.5" cy="15.5" r="2.5"/><path d="M9 17.5V6l11-2v11.5"/>',
  albums: '<circle cx="12" cy="12" r="9"/><circle cx="12" cy="12" r="2.6"/>',
  songs: '<path d="M9 18.5V5.5l10-2v12.5"/><circle cx="6.5" cy="18.5" r="2.5"/><circle cx="16.5" cy="16" r="2.5"/>',
  playlists: '<path d="M4 6h11"/><path d="M4 10.5h11"/><path d="M4 15h6.5"/><circle cx="17" cy="16.5" r="2.5"/><path d="M19.5 16.5V9l2 1"/>',
  folders: '<path d="M3.5 7V17a1.5 1.5 0 0 0 1.5 1.5h14A1.5 1.5 0 0 0 20.5 17V9.5A1.5 1.5 0 0 0 19 8h-7L10 5.5H5A1.5 1.5 0 0 0 3.5 7Z"/>',
  settings: '<circle cx="12" cy="12" r="3"/><path d="M19 12c0-.5 0-1-.1-1.4l2-1.6-2-3.4-2.4 1a7 7 0 0 0-2.4-1.4L13.7 2h-3.4L9.9 5.2a7 7 0 0 0-2.4 1.4l-2.4-1-2 3.4 2 1.6a7.6 7.6 0 0 0 0 2.8l-2 1.6 2 3.4 2.4-1a7 7 0 0 0 2.4 1.4l.4 3.2h3.4l.4-3.2a7 7 0 0 0 2.4-1.4l2.4 1 2-3.4-2-1.6c.1-.4.1-.9.1-1.4Z"/>',
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m20 20-4.8-4.8"/>',
  x: '<path d="M6 6l12 12"/><path d="M18 6 6 18"/>',
  play: '<path d="M7.5 4.8v14.4L19 12 7.5 4.8Z" fill="currentColor" stroke="none"/>',
  pause: '<rect x="6.5" y="5" width="3.6" height="14" rx="1" fill="currentColor" stroke="none"/><rect x="13.9" y="5" width="3.6" height="14" rx="1" fill="currentColor" stroke="none"/>',
  prev: '<path d="M17.5 5.5v13L8 12l9.5-6.5Z" fill="currentColor" stroke="none"/><rect x="5" y="5.5" width="2.2" height="13" rx="1" fill="currentColor" stroke="none"/>',
  next: '<path d="M6.5 5.5v13L16 12 6.5 5.5Z" fill="currentColor" stroke="none"/><rect x="16.8" y="5.5" width="2.2" height="13" rx="1" fill="currentColor" stroke="none"/>',
  shuffle: '<path d="M3.5 6.5h3.2c4.6 0 5.5 10 10.6 10h1.7"/><path d="m16.5 3.5 3 3-3 3"/><path d="M3.5 16.5h3.2c1.6 0 2.8-1.3 3.8-2.9"/><path d="M12.2 9c1-1.5 2.2-2.5 3.8-2.5h3"/><path d="m16.5 16.5 3 3-3 3"/>',
  repeat: '<path d="M17.5 5.5H8A4.5 4.5 0 0 0 8 14.5h8"/><path d="m13 11.5 3 3-3 3"/><path d="M6.5 18.5H16a4.5 4.5 0 0 0 0-9H8"/>',
  "repeat-one": '<path d="M17.5 5.5H8A4.5 4.5 0 0 0 8 14.5h8"/><path d="m13 11.5 3 3-3 3"/><path d="M6.5 18.5H16a4.5 4.5 0 0 0 0-9H8"/><path d="M11.5 7.5l1.5-1v5" stroke-width="1.4"/>',
  volume: '<path d="M3.5 9.5v5H7l4.5 3.8V5.7L7 9.5H3.5Z"/><path d="M14.5 9a4.5 4.5 0 0 1 0 6"/><path d="M16.8 6.8a7.5 7.5 0 0 1 0 10.4"/>',
  mute: '<path d="M3.5 9.5v5H7l4.5 3.8V5.7L7 9.5H3.5Z"/><path d="m15 9.5 5 5"/><path d="m20 9.5-5 5"/>',
  list: '<path d="M8.5 6.5H20"/><path d="M8.5 12H20"/><path d="M8.5 17.5H20"/><circle cx="4.5" cy="6.5" r="1.2" fill="currentColor" stroke="none"/><circle cx="4.5" cy="12" r="1.2" fill="currentColor" stroke="none"/><circle cx="4.5" cy="17.5" r="1.2" fill="currentColor" stroke="none"/>',
  queueadd: '<path d="M9 12h11"/><path d="M14.5 6.5v11"/><path d="M4 7h5"/><path d="M4 11h5"/><path d="M4 15h3"/>',
  heart: '<path d="M12 19.5S4 14.7 4 9.6C4 7 6 5 8.4 5c1.5 0 2.9.8 3.6 2 .7-1.2 2.1-2 3.6-2C18 5 20 7 20 9.6c0 5.1-8 9.9-8 9.9Z"/>',
  star: '<path d="m12 4 2.4 4.9 5.4.8-3.9 3.8.9 5.4-4.8-2.5-4.8 2.5.9-5.4L4.2 9.7l5.4-.8L12 4Z"/>',
  moon: '<path d="M19.5 14A8 8 0 0 1 10 4.5 8 8 0 1 0 19.5 14Z"/>',
  speed: '<path d="M4.5 15.5a8 8 0 1 1 15 0"/><path d="m12 12 4-3.5"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/>',
  mini: '<rect x="4" y="6" width="16" height="12" rx="2"/><rect x="12" y="12" width="6" height="4" rx="1" fill="currentColor" stroke="none"/>',
  maximize: '<rect x="4.5" y="4.5" width="15" height="15" rx="2"/><path d="M4.5 9.5h15"/>',
  minimize: '<rect x="4.5" y="4.5" width="15" height="15" rx="2"/><path d="M9.5 4.5v15"/>',
  minus: '<path d="M5.5 12h13"/>',
  winmax: '<rect x="6" y="6" width="12" height="12" rx="2"/>',
  "chevron-down": '<path d="m6 9.5 6 6 6-6"/>',
  "chevron-up": '<path d="m6 14.5 6-6 6 6"/>',
  "chevron-right": '<path d="m9.5 6 6 6-6 6"/>',
  "chevron-left": '<path d="m14.5 6-6 6 6 6"/>',
  download: '<path d="M12 4v10"/><path d="m7.5 10.5 4.5 4.5 4.5-4.5"/><path d="M5 19.5h14"/>',
  stream: '<circle cx="12" cy="12" r="2.2"/><path d="M7.8 7.8a6 6 0 0 0 0 8.4"/><path d="M16.2 16.2a6 6 0 0 0 0-8.4"/><path d="M5 5a10 10 0 0 0 0 14"/><path d="M19 19a10 10 0 0 0 0-14"/>',
  folderplus: '<path d="M3.5 7V17a1.5 1.5 0 0 0 1.5 1.5h14A1.5 1.5 0 0 0 20.5 17V9.5A1.5 1.5 0 0 0 19 8h-7L10 5.5H5A1.5 1.5 0 0 0 3.5 7Z"/><path d="M12 11v6"/><path d="M9 14h6"/>',
  trash: '<path d="M5 7h14"/><path d="M8 7V5h8v2"/><path d="M6.5 7 7.5 20h9L17.5 7"/><path d="M10.5 10.5v6"/><path d="M13.5 10.5v6"/>',
  edit: '<path d="M4 20h4L20 8l-4-4L4 16v4Z"/><path d="m13.5 6.5 4 4"/>',
  plus: '<path d="M12 5v14"/><path d="M5 12h14"/>',
  columns: '<rect x="4" y="5" width="16" height="14" rx="2"/><path d="M10 5v14"/><path d="M15 5v14"/>',
  radio: '<circle cx="12" cy="12" r="2"/><path d="M8.5 15.5a5 5 0 0 1 0-7"/><path d="M15.5 8.5a5 5 0 0 1 0 7"/><path d="M5.7 18.3a9 9 0 0 1 0-12.6"/><path d="M18.3 5.7a9 9 0 0 1 0 12.6"/>',
  check: '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
  sort: '<path d="M7 5v14"/><path d="m4 16 3 3 3-3"/><path d="M17 19V5"/><path d="m14 8 3-3 3 3"/>',
  info: '<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5"/><circle cx="12" cy="8" r="1" fill="currentColor" stroke="none"/>',
  warning: '<path d="M12 4 21 19.5H3L12 4Z"/><path d="M12 10v4.5"/><circle cx="12" cy="17" r=".9" fill="currentColor" stroke="none"/>',
  clock: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7v5.5l3.5 2"/>',
};
function icon(name, cls) {
  return `<span class="ic ${cls || ""}"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICONS[name] || ICONS.info}</svg></span>`;
}
/* bind every element carrying data-ic */
function hydrateIcons(root) {
  (root || document).querySelectorAll("[data-ic]").forEach((n) => {
    n.innerHTML = icon(n.dataset.ic);
  });
}

/* ---------- IPC ---------- */
const IPC = (() => {
  let seq = 1;
  const pending = new Map();
  const listeners = new Map();
  function send(msg) {
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify(msg));
    }
  }
  function call(cmd, args) {
    return new Promise((resolve) => {
      const id = seq++;
      pending.set(id, resolve);
      send({ id, cmd, args: args || {} });
      setTimeout(() => {
        if (pending.has(id)) { pending.delete(id); resolve(null); }
      }, 20000);
    });
  }
  function fire(name, payload) {
    (listeners.get(name) || []).forEach((fn) => {
      try { fn(payload); } catch (err) { console.error(err); }
    });
  }
  return {
    call,
    post: (msg) => send(msg),
    on(name, fn) {
      if (!listeners.has(name)) listeners.set(name, []);
      listeners.get(name).push(fn);
    },
    _reply(id, ok, data) {
      const res = pending.get(id);
      if (res) { pending.delete(id); res(ok ? data : null); }
    },
    _event: fire,
  };
})();
window.__smp = {
  reply: (id, ok, data) => IPC._reply(id, ok, data),
  event: (name, payload) => IPC._event(name, payload),
};
/* artwork base: same-origin /art/ hits the app's file handler; tests override it */
const artSrc = (id) => (id ? (window.__ART_BASE || new URL("/art/", location.href).href) + id : null);

/* pop-up window plumbing: token -> {onPick, onClose} while a pop-up is open */
const POPUP_MODE = new URLSearchParams(location.search).has("popup");
const TOAST_MODE = new URLSearchParams(location.search).has("toast");
const popupWaiters = new Map();
let popupSeq = 0, popupTokenNow = null;

/* ---------- state ---------- */
const S = {
  settings: null,
  overview: null,
  page: "home",
  params: {},
  navStack: [],
  songsSort: "title",
  songsDir: "asc",
  songsCols: null,
  selection: new Set(),
  anchor: null,
  queue: { items: [], index: -1 },
  player: { playing: false, position: 0, duration: 0, volume: 0.64, shuffle: false, loop: "off", sleepTimer: null, speed: 1, track: null },
  online: { open: false, busy: false, q: "", soulseek: [], youtube: [] },
  downloads: new Map(),
  queueOpen: false,
  mini: false,
  np: false,
  lyrics: { trackId: null, data: null },
  scan: null,
};

/* ---------- toasts ---------- */
/* Toasts open in their own glass window above the playback bar. The toast
   page cannot read settings, so the motion it should use travels with each one. */
function toast(kind, title, text, extra) {
  const r = document.documentElement;
  const still = (r.dataset.still || "").split(" ").includes("toasts");
  const motion = { on: r.dataset.motion !== "off" && !still, speed: r.dataset.speed || "normal" };
  const x = extra || {};
  IPC.call("toast.show", { kind: kind || "ok", title: String(title || ""), text: String(text || ""), art: x.art || null, ic: x.ic || "", key: x.key || "", motion }).catch(() => {});
}
/* A song toast leads with its cover, like Spotify; others with a status icon. */
function toastNode(kind, title, text, art, ic) {
  const t = el("div", "toast pop-surface" + (kind === "error" ? " error" : kind === "warn" ? " warn" : "") + (art ? " has-art" : ""));
  const lead = art
    ? `<img class="toast-art" alt="" decoding="sync" src="${esc(artSrc(art))}">`
    : icon(kind === "error" || kind === "warn" ? "warning" : (ic && ICONS[ic] ? ic : "check"));
  t.innerHTML = `${lead}<div><b>${esc(title)}</b><p>${esc(text || "")}</p></div>`;
  return t;
}
function readDur(node, name) {
  const raw = getComputedStyle(node || document.documentElement).getPropertyValue(name) || "0ms";
  const n = parseInt(raw, 10);
  return isFinite(n) && n > 0 ? n : 0;
}

/* ---------- open and close motion for pop-ups ---------- */
function openPop(node, anim) {
  node.classList.remove("hidden", "closing");
  node.classList.remove("anim-in-top", "anim-in-right", "anim-in-centre");
  node.classList.remove("anim-out-top", "anim-out-right", "anim-out-centre");
  clearTimeout(node._closeT);
  if (readDur(node, "--dur-open") > 0) {
    void node.offsetWidth;
    node.classList.add("anim-in-" + anim);
  }
}
function closePop(node, anim, remove) {
  if (node.classList.contains("hidden") || node.classList.contains("closing")) return;
  const finish = () => {
    if (remove) node.remove(); else node.classList.add("hidden");
    node.classList.remove("closing", "anim-out-" + anim);
  };
  const dur = readDur(node, "--dur-close");
  if (dur > 0) {
    node.classList.add("closing");
    node.classList.remove("anim-in-top", "anim-in-right", "anim-in-centre");
    node.classList.add("anim-out-" + anim);
    node._closeT = setTimeout(finish, dur + 20);
  } else finish();
}

/* ---------- pop-ups through the native acrylic window (SPEC.md contract) ---------- */
function popupOpen(kind, opts) {
  opts = opts || {};
  const token = "p" + (++popupSeq);
  popupWaiters.set(token, opts);
  popupTokenNow = token;
  return IPC.call("popup.open", {
    token, kind,
    anchor: opts.anchor || { x: 0, y: 0, w: 0, h: 0 },
    placement: opts.placement || "below",
    title: opts.title,
    items: opts.items,
    body: opts.body,
    motion: { on: document.documentElement.dataset.motion !== "off", speed: document.documentElement.dataset.speed || "normal", still: document.documentElement.dataset.still || "" },
  });
}
function popupClose() {
  if (popupTokenNow != null) IPC.call("popup.close", { token: popupTokenNow });
}

/* menus: {label, ic, fn, check, hint, danger, disabled, children} or "sep" */
function convMenu(items, prefix, fns) {
  const out = [];
  (items || []).forEach((it, i) => {
    if (it === "sep" || it.sep) { out.push({ id: prefix + i, sep: true }); return; }
    const id = prefix + i;
    const row = { id, label: it.label, icon: it.ic, checked: !!it.check };
    if (it.hint) row.hint = it.hint;
    if (it.danger) row.danger = true;
    if (it.disabled) row.disabled = true;
    if (it.children) row.children = convMenu(it.children, id + ".", fns);
    else fns[id] = it.fn;
    out.push(row);
  });
  return out;
}
function showMenu(items, x, y) {
  const fns = {};
  const rows = convMenu(items, "m", fns);
  return popupOpen("menu", {
    anchor: { x, y, w: 0, h: 0 },
    placement: "point",
    items: rows,
    onPick: (id) => { const fn = fns[id]; if (fn) fn(); },
  });
}

/* pick list under a combo field */
function showListbox(fieldNode, options, current, onPick, onClose) {
  const fr = fieldNode.getBoundingClientRect();
  const rows = options.map((opt, i) => ({
    id: String(i),
    label: typeof opt === "string" ? opt : opt.label,
    checked: opt === current,
  }));
  return popupOpen("list", {
    anchor: { x: fr.left, y: fr.top, w: fr.width, h: fr.height },
    placement: "below",
    items: rows,
    onPick,
    onClose,
  });
}

/* dialog: actions {label, primary, fn(values)}; inputs in the body carry data-name */
function showDialog(title, bodyHTML, actions) {
  const rows = (actions || []).map((a, i) => ({ id: "a" + i, label: a.label, primary: !!a.primary }));
  return popupOpen("dialog", {
    anchor: { x: 0, y: 0, w: window.innerWidth, h: window.innerHeight },
    placement: "center",
    title,
    body: bodyHTML,
    items: rows,
    onPick: (id, vals) => {
      const a = (actions || []).find((x, i) => "a" + i === id);
      if (a && a.fn) a.fn(vals || {});
    },
  });
}

/* ---------- shared builders ---------- */
function artImg(src, cls, iconCls) {
  if (src) {
    const im = el("img", cls);
    im.loading = "lazy";
    im.alt = "";
    im.src = src;
    im.addEventListener("error", () => { const d = el("div", cls + " ph", icon(iconCls || "songs")); im.replaceWith(d); });
    return im;
  }
  return el("div", cls + " ph", icon(iconCls || "songs"));
}
/* Swap a cover in place only once the new picture is decoded, so the box
   never shows empty between songs (the flash on every song change). */
function swapCover(box, key, make) {
  box.dataset.want = key;
  const node = make();
  const img = node.tagName === "IMG" ? node : null;
  if (!img || !box.firstChild) { box.replaceChildren(node); return; }
  img.loading = "eager";
  const put = () => { if (box.dataset.want === key) box.replaceChildren(node); };
  (img.decode ? img.decode() : Promise.resolve()).then(put, put);
}
function trackRow(t, opts) {
  opts = opts || {};
  const r = el("div", "row");
  r.dataset.id = t.id;
  const num = el("div", "r-num", String(opts.num != null ? opts.num : ""));
  const art = artImg(artSrc(t.artworkId), "r-art", "songs");
  const titles = el("div", "r-titles");
  const name = el("div", "r-name", esc(t.title));
  const sub = el("div", "r-sub");
  sub.innerHTML = (t.artists || []).map((a) => `<span class="lnk" data-artist="${esc(a)}">${esc(a)}</span>`).join('<span class="sep">·</span>')
    + ((t.album && !opts.noAlbum) ? `<span class="sep">·</span><span class="lnk" data-album="${esc(t.albumKey)}">${esc(t.album)}</span>` : "");
  titles.append(name, sub);
  const meta = el("div", "r-meta", fmtTime(t.duration));
  r.append(opts.noNum ? art : num, art, titles, meta);
  if (t.love) {
    const lv = el("span", "badge-love");
    lv.innerHTML = icon("heart");
    r.appendChild(lv);
  }
  r.classList.toggle("playing", S.player.track && S.player.track.id === t.id);
  r.addEventListener("dblclick", () => {
    if (enqueueByDefault()) { addToQueue([t.id]); return; }
    playFromList(opts.listIds || [t.id], (opts.listIds || [t.id]).indexOf(t.id));
  });
  r.addEventListener("contextmenu", (e) => { e.preventDefault(); trackMenu([t.id], e.clientX, e.clientY, opts.ctx); });
  return r;
}
function tile(o) {
  const t = el("div", "tile eframe");
  const wrap = el("div", "art-wrap");
  const a = artImg(artSrc(o.art), "art", o.icon || "albums");
  wrap.appendChild(a);
  const play = el("button", "tileplay");
  play.innerHTML = icon("play");
  play.title = "Play " + o.name;
  play.setAttribute("aria-label", "Play " + o.name);
  play.addEventListener("click", (e) => { e.stopPropagation(); o.onPlay && o.onPlay(); });
  wrap.appendChild(play);
  t.appendChild(wrap);
  t.appendChild(el("div", "tile-name", esc(o.name)));
  t.appendChild(el("div", "tile-sub", esc(o.sub || "")));
  t.addEventListener("click", o.onOpen);
  t.addEventListener("contextmenu", (e) => { e.preventDefault(); o.onMenu && o.onMenu(e.clientX, e.clientY); });
  return t;
}
function stateBox(kind, iconName, title, text, actionLabel, onAction) {
  const box = el("div", "state-box" + (kind === "error" ? " error" : ""));
  box.innerHTML = `<div class="big">${icon(iconName)}</div><b>${esc(title)}</b><p>${esc(text)}</p>`;
  if (actionLabel) {
    const b = el("button", "btn primary", esc(actionLabel));
    b.addEventListener("click", onAction);
    box.appendChild(b);
  }
  return box;
}

/* ---------- play helpers ---------- */
async function playTracksOf(list) {
  await playFromList(list.map((t) => t.id), 0);
}
/* ---------- song actions ----------
   Every like, rating and playlist add goes through here, so each one says
   what it did in a toast, the way Spotify does (owner, 2026-12-03). */
function songsLabel(ids) {
  if (ids.length !== 1) return ids.length + " songs";
  const t = knownTrack(ids[0]);
  return (t && t.title) || "This song";
}
function songsArt(ids) {
  const t = ids.length ? knownTrack(ids[0]) : null;
  return (t && t.artworkId) || null;
}
function starsText(n) { return n ? `Rated ${n} ${n === 1 ? "star" : "stars"}` : "Rating cleared"; }
async function setLove(ids, on) {
  ids = ids.filter((id) => id != null);
  if (!ids.length) return;
  const res = await Promise.all(ids.map((id) => IPC.call("track.setLove", { id, love: on })));
  if (res.some((r) => !r)) { toast("error", "Likes did not save", "The library could not be written. Try again."); return; }
  toast("ok", songsLabel(ids), on ? "Added to Likes" : "Removed from Likes", { art: songsArt(ids), ic: "heart", key: "love:" + ids.join(",") });
}
async function setRating(ids, n) {
  ids = ids.filter((id) => id != null);
  if (!ids.length) return;
  const res = await Promise.all(ids.map((id) => IPC.call("track.setRating", { id, rating: n })));
  if (res.some((r) => !r)) { toast("error", "Rating did not save", "The library could not be written. Try again."); return; }
  toast("ok", songsLabel(ids), starsText(n), { art: songsArt(ids), ic: "star", key: "rate:" + ids.join(",") });
}
async function addToPlaylist(ids, p) {
  if (!ids.length || !p) return;
  const res = await IPC.call("playlists.add", { path: p.path, trackIds: ids });
  if (!res) { toast("error", "Could not add to " + p.name, "The playlist file could not be written."); return; }
  toast("ok", songsLabel(ids), "Added to " + p.name, { art: songsArt(ids), ic: "playlists" });
}
function trackMenu(ids, x, y, ctx) {
  const multi = ids.length > 1;
  const rateKids = [0, 1, 2, 3, 4, 5].map((n) => ({
    label: n === 0 ? "No rating" : n + (n === 1 ? " star" : " stars"), ic: "star",
    fn: () => setRating(ids, n),
  }));
  const plKids = (S.playlists || []).map((p) => ({
    label: p.name, ic: "playlists",
    fn: () => addToPlaylist(ids, p),
  }));
  plKids.push("sep", { label: "New playlist", ic: "plus", fn: () => newPlaylistDialog(ids) });
  const items = [
    { label: multi ? "Play now" : "Play now", ic: "play", fn: async () => { await playFromList(ids, 0); } },
    { label: "Play next", ic: "next", fn: () => IPC.call("player.queueAdd", { trackIds: ids, next: true }).then(() => toast("ok", songsLabel(ids), "Plays next", { art: songsArt(ids), ic: "next" })) },
    { label: "Add to queue", ic: "queueadd", fn: () => addToQueue(ids) },
    "sep",
    { label: "Add to playlist", ic: "plus", children: plKids },
    allLoved(ids)
      ? { label: "Remove from Likes", ic: "heart", fn: () => setLove(ids, false) }
      : { label: "Add to Likes", ic: "heart", fn: () => setLove(ids, true) },
    { label: "Rate", ic: "star", children: rateKids },
  ];
  if (ctx && ctx.playlist) {
    items.push("sep", { label: "Remove from this playlist", ic: "x", fn: async () => {
      const pl = S.playlistsState && S.playlistsState.current;
      if (!pl) return;
      const idxs = ctx.indexes || [];
      await IPC.call("playlists.remove", { path: pl.path, indexes: idxs });
      toast("ok", songsLabel(ids), "Removed from " + pl.name, { art: songsArt(ids), ic: "playlists" });
      refreshPlaylist(pl.path);
    } });
  }
  items.push("sep",
    { label: "Show in folder", ic: "folders", fn: () => IPC.call("track.showInFolder", { id: ids[0] }) },
    { label: "Delete", ic: "trash", fn: () => confirmDelete(ids) });
  showMenu(items, x, y);
}
/* What the page already knows about a song, from whichever list holds it. */
function knownTrack(id) {
  if (S.player.track && S.player.track.id === id) return S.player.track;
  if (S.likes) { const t = S.likes.find((x) => x.id === id); if (t) return t; }
  if (S.songs && S.songs.cache) for (const t of S.songs.cache.values()) if (t && t.id === id) return t;
  const pl = S.playlistsState && S.playlistsState.tracks;
  if (pl) { const t = pl.find((x) => x.id === id); if (t) return t; }
  return null;
}
function allLoved(ids) { return ids.length > 0 && ids.every((id) => { const t = knownTrack(id); return !!(t && t.love); }); }
function confirmDelete(ids) {
  showDialog("Delete from library",
    `<p>Delete ${ids.length === 1 ? "this song" : ids.length + " songs"} from your library? The files move to the Recycle Bin.</p>`,
    [
      { label: "Cancel" },
      { label: "Delete", primary: true, fn: async () => { await IPC.call("track.delete", { ids }); S.selection.clear(); renderPage(); } },
    ]);
}
async function newPlaylistDialog(addIds) {
  showDialog("New playlist",
    `<input class="txtbox" type="text" data-name="name" placeholder="Playlist name" required spellcheck="false">`,
    [
      { label: "Cancel" },
      { label: "Create", primary: true, fn: async (vals) => {
        const name = String((vals && vals.name) || "").trim();
        if (!name) return;
        const res = await IPC.call("playlists.create", { name });
        await loadPlaylists();
        const p = res && res.path ? res : (S.playlists || []).find((p) => p.name === name);
        if (p && addIds && addIds.length) await addToPlaylist(addIds, p);
        else if (p) toast("ok", "Playlist made", p.name || name, { ic: "playlists" });
        if (p && p.path) nav("playlist", { path: p.path }); else nav("playlists");
      } },
    ]);
}

/* ---------- settings application ---------- */
function applySettings() {
  const st = S.settings || {};
  const r = document.documentElement;
  const ap = st.appearance || {};
  const fam = (ap.fontFamily || "FiraCode Nerd Font").replace(/"/g, "");
  r.style.setProperty("--font", `"${fam}", monospace`);
  r.style.setProperty("--enh-font-weight", String(ap.fontWeight || 500));
  r.style.setProperty("--blur", (ap.blur || 22) + "px");
  const mo = st.motion || {};
  const g = st._motion || {};
  const LEVELS = ["veryquick", "quick", "normal", "relaxed", "slow"];
  const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const on = mo.enabled !== false && g.globalOn !== false && g.systemOn !== false && !reduced;
  const speed = LEVELS.includes(mo.speed) ? mo.speed : (LEVELS.includes(g.globalSpeed) ? g.globalSpeed : "normal");
  r.dataset.motion = on ? "on" : "off";
  r.dataset.speed = speed !== "normal" ? speed : "";
  const surf = mo.surfaces || {};
  r.dataset.still = Object.keys(surf).filter((k) => surf[k] === false).join(" ");
  const be = st.behaviour || {};
  if (be.showArtwork === false) r.dataset.noart = "1"; else delete r.dataset.noart;
  applyColors(ap.colors);
  applyBarLayout(ap.barLayout);
  r.dataset.titlebar = ap.titleBar === "app" ? "app" : "native";
  queueFit();
}

/* ---------- colours, bar layout, zoom ---------- */
const HEX = /^#[0-9a-f]{6}$/i;
const COLOR_DEFAULT = { preset: "mocha", from: "#89B4FA", to: "#CBA6F7", fill: "#181825", glass: 60 };
const COLOR_PRESETS = [
  ["mocha", "Blue to mauve", "#89B4FA", "#CBA6F7"],
  ["lavender", "Lavender to pink", "#B4BEFE", "#F5C2E7"],
  ["teal", "Teal to blue", "#94E2D5", "#89B4FA"],
  ["peach", "Peach to red", "#FAB387", "#F38BA8"],
  ["green", "Green to teal", "#A6E3A1", "#94E2D5"],
];
function colorsNow() {
  const c = Object.assign({}, COLOR_DEFAULT, ((S.settings || {}).appearance || {}).colors || {});
  if (!HEX.test(c.from)) c.from = COLOR_DEFAULT.from;
  if (!HEX.test(c.to)) c.to = COLOR_DEFAULT.to;
  if (!HEX.test(c.fill)) c.fill = COLOR_DEFAULT.fill;
  c.glass = Math.min(100, Math.max(20, Number(c.glass) || COLOR_DEFAULT.glass));
  return c;
}
function applyColors() {
  const c = colorsNow();
  const r = document.documentElement.style;
  r.setProperty("--blue", c.from);
  r.setProperty("--mauve", c.to);
  r.setProperty("--mantle", c.fill);
  document.querySelectorAll("#wave-grad stop").forEach((st, i) => st.setAttribute("stop-color", i ? c.to : c.from));
}
const BAR_GROUPS = ["np", "controls", "utils"];
const BAR_SLOTS = ["left", "middle", "right"];
function barLayoutNow() {
  const l = Object.assign({ np: "left", controls: "middle", utils: "right" }, ((S.settings || {}).appearance || {}).barLayout || {});
  const used = new Set(BAR_GROUPS.map((g) => l[g]));
  if (used.size !== 3 || ![...used].every((v) => BAR_SLOTS.includes(v))) return { np: "left", controls: "middle", utils: "right" };
  return l;
}
function applyBarLayout() {
  const l = barLayoutNow();
  BAR_GROUPS.forEach((g) => {
    const n = document.querySelector("#playbar ." + g);
    if (!n) return;
    BAR_SLOTS.forEach((s) => n.classList.toggle("slot-" + s, l[g] === s));
  });
  queueFit();
}
// Narrow windows: tabs drop their words before anything is cut off, and the play
// bar drops extras (speed and sleep, then stars, then the volume box) before two
// groups touch. Each pass starts from the full layout and measures, so it never sticks.
const BAR_TIGHT = ["", "tight1", "tight2", "tight3"];
function barCollides() {
  const row = document.querySelector("#playbar .playbar-row");
  if (!row) return false;
  const rr = row.getBoundingClientRect();
  const rs = BAR_GROUPS.map((g) => document.querySelector("#playbar ." + g))
    .filter((n) => n && n.offsetParent).map((n) => n.getBoundingClientRect())
    .sort((a, b) => a.left - b.left);
  if (rs.some((r) => r.left < rr.left - 1 || r.right > rr.right + 1)) return true;
  for (let i = 1; i < rs.length; i++) if (rs[i].left - rs[i - 1].right < 8) return true;
  return false;
}
function fitChrome() {
  const tabs = $("#tabs");
  if (tabs) {
    tabs.classList.remove("icons");
    if (tabs.scrollWidth > tabs.clientWidth + 1) tabs.classList.add("icons");
  }
  const bar = $("#playbar");
  if (bar) {
    for (const t of BAR_TIGHT) {
      BAR_TIGHT.forEach((c) => c && bar.classList.remove(c));
      if (t) bar.classList.add(t);
      if (!barCollides()) break;
    }
  }
}
var fitQueued = false;
function queueFit() {
  if (fitQueued) return;
  fitQueued = true;
  requestAnimationFrame(() => { fitQueued = false; fitChrome(); });
}
if (typeof ResizeObserver === "function") {
  const ro = new ResizeObserver(queueFit);
  document.addEventListener("DOMContentLoaded", () => {
    ro.observe(document.documentElement);
    document.querySelectorAll("#playbar .np-meta, #npTitle, #npArtist").forEach((n) => ro.observe(n));
  });
}
window.addEventListener("resize", queueFit);
// Picking a spot another group holds swaps the two, so nothing ever overlaps.
function setBarSlot(group, slot) {
  const l = barLayoutNow();
  const other = BAR_GROUPS.find((g) => g !== group && l[g] === slot);
  if (other) l[other] = l[group];
  l[group] = slot;
  setSetting("appearance.barLayout", l);
}
function zoomNow() { return Number(((S.settings || {}).appearance || {}).zoom) || 1; }
function setZoom(z) {
  const v = Math.round(Math.min(2, Math.max(0.5, z)) * 10) / 10;
  if (!S.settings) S.settings = {};
  setSetting("appearance.zoom", v);
}

/* ---------- tabs and router ---------- */
const TABS = [
  ["home", "Home", "home"], ["artists", "Artists", "artists"], ["genres", "Genres", "genres"],
  ["albums", "Albums", "albums"], ["songs", "Songs", "songs"], ["likes", "Likes", "heart"],
  ["playlists", "Playlists", "playlists"],
  ["folders", "Folders", "folders"], ["settings", "Settings", "settings"],
];
function buildTabs() {
  const tabs = $("#tabs");
  tabs.innerHTML = "";
  TABS.forEach(([id, label, ic]) => {
    const b = el("button", "tab");
    b.dataset.page = id;
    b.innerHTML = `${icon(ic)}<span>${label}</span>`;
    b.title = label;
    b.setAttribute("aria-label", label);
    b.addEventListener("click", () => nav(id));
    tabs.appendChild(b);
  });
  queueFit();
}
function markTabs() {
  document.querySelectorAll("#tabs .tab").forEach((b) => b.classList.toggle("on", b.dataset.page === S.page));
}
function nav(page, params, replace) {
  if (!replace) S.navStack.push({ page: S.page, params: S.params });
  S.page = page; S.params = params || {};
  S.renderToken = (S.renderToken || 0) + 1;
  markTabs();
  renderPage();
}
function goBack() {
  const prev = S.navStack.pop() || { page: "home", params: {} };
  S.page = prev.page; S.params = prev.params;
  S.renderToken = (S.renderToken || 0) + 1;
  markTabs();
  renderPage();
}
/* Pages build off screen and replace the old one in a single step, so the
   app never shows a blank frame between them (owner bug, 2026-12-02). A
   slow page swaps in after a short wait and fills in where it stands. */
const PAGE_SWAP_MS = 250;
function renderPage() {
  const old = $("#page");
  const key = S.page + "|" + JSON.stringify(S.params || {});
  const same = !!old && old.dataset.key === key;
  const root = el("main", "page");
  root.tabIndex = -1;
  root.dataset.key = key;
  if (S.animPage !== S.page) { S.animPage = S.page; root.classList.add("page-anim"); }
  S.songsRender = null; S.songsRefresh = null;
  const token = S.renderToken;
  let swapped = false;
  const swap = () => {
    if (swapped || token !== S.renderToken) return;
    swapped = true;
    const cur = $("#page");
    const top = same && cur ? cur.scrollTop : 0;
    if (cur) { cur.removeAttribute("id"); cur.replaceWith(root); }
    root.id = "page";
    if (top) root.scrollTop = top;
    if (S.songsRender) S.songsRender(); // the list measures itself once it is on screen
  };
  /* A refresh of the page already on screen (a scan found new songs, a play
     count moved) keeps the old page up until the new one is complete and
     its covers are painted. Swapping early showed empty cover boxes for a
     moment, the flicker the owner kept seeing (2026-12-03). */
  const settle = async () => {
    const cur = $("#page");
    if (!same || !cur) return swap();
    const have = new Set(Array.from(cur.querySelectorAll("img")).filter((i) => i.complete && i.naturalWidth).map((i) => i.src));
    const waits = Array.from(root.querySelectorAll("img")).filter((i) => have.has(i.src)).map((i) => {
      i.loading = "eager";
      return i.decode().catch(() => {});
    });
    if (waits.length) await Promise.race([Promise.all(waits), new Promise((r) => setTimeout(r, 400))]);
    swap();
  };
  const timer = same ? 0 : setTimeout(swap, PAGE_SWAP_MS);
  const fn = {
    home: screenHome, artists: screenArtists, genres: screenGenres, albums: screenAlbums,
    songs: screenSongs, likes: screenLikes, playlists: screenPlaylists, folders: screenFolders,
    settings: screenSettings, search: screenSearch, artist: screenArtist, album: screenAlbum,
    genre: screenGenre, playlist: screenPlaylist,
  }[S.page] || screenHome;
  return fn(root, token).catch((err) => {
    if (token !== S.renderToken) return;
    root.innerHTML = "";
    root.className = "page";
    root.appendChild(stateBox("error", "warning", "This page did not load", String(err && err.message || err), "Try again", () => renderPage()));
  }).finally(() => { clearTimeout(timer); return settle(); });
}
function pageHead(title, sub, tools) {
  const h = el("div", "page-head");
  if (S.navStack.length && ["artist", "album", "genre", "playlist"].includes(S.page)) {
    const back = el("button", "backbtn", icon("chevron-left"));
    back.title = "Back";
    back.setAttribute("aria-label", "Back");
    back.addEventListener("click", goBack);
    h.appendChild(back);
  }
  const t = el("div", "page-head-text");
  t.appendChild(el("div", "page-title", esc(title)));
  if (sub) t.appendChild(el("div", "page-sub", sub));
  h.appendChild(t);
  if (tools) { const w = el("div", "page-head-tools"); tools.forEach((n) => w.appendChild(n)); h.appendChild(w); }
  return h;
}

/* ---------- library data ---------- */
async function loadPlaylists() { const r = await IPC.call("playlists.list"); S.playlists = r || []; return S.playlists; }

/* ---------- home ---------- */
async function screenHome(root, token) {
  const ov = S.overview || await IPC.call("library.overview");
  if (token !== S.renderToken) return;
  S.overview = ov;
  root.appendChild(pageHead("Home", ov && ov.tracks ? fmtCount(ov.tracks) + " songs ready" : ""));
  if (!ov || !ov.tracks) {
    root.appendChild(stateBox("info", "home", "Your library is empty",
      "No songs yet. Add the folder where your music lives and it fills up on its own.",
      "Add a music folder", () => nav("folders")));
    return;
  }
  const stats = el("div", "stats");
  [[ov.tracks, "songs", "songs"], [ov.artists, "artists", "artists"], [ov.albums, "albums", "albums"], [ov.playlists, "playlists", "playlists"]].forEach(([n, l, page]) => {
    const s = el("button", "stat eframe");
    s.title = "Open " + l;
    s.appendChild(el("div", "stat-value", fmtCount(n)));
    s.appendChild(el("div", "stat-label", l));
    s.addEventListener("click", () => nav(page));
    stats.appendChild(s);
  });
  root.appendChild(stats);

  const radio = el("div", "radio-line block");
  radio.innerHTML = `${icon("radio")}<span>Start a radio from anything you like, it plays songs close to what you listen to.</span>`;
  const rb = el("button", "btn small", "Start radio");
  rb.addEventListener("click", () => IPC.call("player.radio", {}));
  radio.appendChild(rb);
  root.appendChild(radio);

  const albums = await IPC.call("library.albums", { sort: "dateAdded" });
  if (token !== S.renderToken) return;
  if (albums && albums.length) {
    const blk = el("div", "block");
    const row = el("div", "h2-row");
    const h = el("div", "h2 lnk", "Recently added");
    h.addEventListener("click", () => nav("albums"));
    const more = el("button", "btn small", "All albums");
    more.addEventListener("click", () => nav("albums"));
    row.append(h, more);
    blk.appendChild(row);
    blk.appendChild(albumGrid(albums.slice(0, 12), token));
    root.appendChild(blk);
  }
  const top = await IPC.call("library.tracks", { sort: "playCount", offset: 0, limit: 8 });
  if (token !== S.renderToken) return;
  if (top && top.items && top.items.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Most played"));
    const rows = el("div", "rows");
    const ids = top.items.map((t) => t.id);
    top.items.forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids })));
    blk.appendChild(rows);
    root.appendChild(blk);
  }
}
function albumGrid(albums, token) {
  const g = el("div", "grid");
  albums.forEach((a) => {
    g.appendChild(tile({
      name: a.title || a.name || "?", sub: (a.artists || a.artist || [""])[0] || (a.year ? String(a.year) : ""),
      art: a.artworkId, icon: "albums",
      onOpen: () => nav("album", { albumKey: a.albumKey || a.key || a.title }),
      onPlay: () => playFromList([a.albumKey], 0),
      onMenu: (x, y) => showMenu([
        { label: "Play now", ic: "play", fn: () => IPC.call("player.play", { albumKey: a.albumKey || a.key }) },
        { label: "Play next", ic: "next", fn: () => IPC.call("player.queueAdd", { trackIds: [a.albumKey], next: true }) },
        { label: "Show artist", ic: "artists", fn: () => a.artist && nav("artist", { name: a.artist }) },
      ], x, y),
    }));
  });
  return g;
}

/* ---------- artists / genres / albums screens ---------- */
async function screenArtists(root, token) {
  const list = await IPC.call("library.artists", { kind: "track" });
  if (token !== S.renderToken) return;
  root.appendChild(pageHead("Artists", list && list.length ? fmtCount(list.length) + " artists" : ""));
  if (!list || !list.length) return root.appendChild(emptyLibraryBox());
  const g = el("div", "grid");
  list.forEach((a) => g.appendChild(tile({
    name: a.name, sub: a.albumCount ? a.albumCount + " albums" : "",
    art: a.imageId || a.artworkId, icon: "artists",
    onOpen: () => nav("artist", { name: a.name }),
    onPlay: () => IPC.call("player.play", { artist: a.name }),
    onMenu: (x, y) => showMenu([
      { label: "Play now", ic: "play", fn: () => IPC.call("player.play", { artist: a.name }) },
      { label: "Play next", ic: "next", fn: () => IPC.call("player.queueAdd", { trackIds: [a.name], next: true }) },
    ], x, y),
  })));
  root.appendChild(g);
}
async function screenGenres(root, token) {
  const list = await IPC.call("library.genres");
  if (token !== S.renderToken) return;
  root.appendChild(pageHead("Genres", list && list.length ? fmtCount(list.length) + " genres" : ""));
  if (!list || !list.length) return root.appendChild(emptyLibraryBox());
  const g = el("div", "grid");
  list.forEach((gn) => g.appendChild(tile({
    name: gn.name, sub: gn.trackCount ? gn.trackCount + " songs" : "", art: gn.artworkId, icon: "genres",
    onOpen: () => nav("genre", { name: gn.name }),
    onPlay: () => IPC.call("player.play", { genre: gn.name }),
    onMenu: (x, y) => showMenu([
      { label: "Play now", ic: "play", fn: () => IPC.call("player.play", { genre: gn.name }) },
      { label: "Play next", ic: "next", fn: () => IPC.call("player.queueAdd", { trackIds: [gn.name], next: true }) },
    ], x, y),
  })));
  root.appendChild(g);
}
async function screenAlbums(root, token) {
  const list = await IPC.call("library.albums", { sort: "artist" });
  if (token !== S.renderToken) return;
  root.appendChild(pageHead("Albums", list && list.length ? fmtCount(list.length) + " albums" : ""));
  if (!list || !list.length) return root.appendChild(emptyLibraryBox());
  root.appendChild(albumGrid(list, token));
}
function emptyLibraryBox() {
  return stateBox("info", "songs", "Nothing here yet",
    "Your music folders are still being read, or none are set. Add a folder on the Folders page.",
    "Open Folders", () => nav("folders"));
}

/* ---------- songs table (virtualised) ---------- */
const SONG_COLS = [
  ["num", "#"], ["art", ""], ["title", "Title"], ["artist", "Artists"], ["album", "Album"],
  ["genres", "Genres"], ["year", "Year"], ["dur", "Time"], ["rating", "Rating"], ["plays", "Plays"], ["love", "Loved"],
  ["added", "Date added"], ["modified", "Date modified"],
];
const COL_SORT = { num: "trackNo", artist: "artist", album: "album", genres: "genres", year: "year", dur: "duration", rating: "rating", plays: "playCount", love: "love", title: "title", added: "dateAdded", modified: "dateModified" };
function fmtDate(v) {
  if (!v) return "";
  const ms = v > 1e12 ? v : v * 1000;
  const d = new Date(ms);
  if (isNaN(d)) return "";
  return d.toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
}
const ROW_H = 30, PAGE_N = 200;
/* short columns sit centred under a centred label */
const MID_COLS = new Set(["num", "year", "dur", "rating", "plays", "love", "added", "modified"]);
const COL_MIN = { art: 34 };
let colWidthCache = null; // read once, not once per row
function loadColWidths() {
  if (!colWidthCache) {
    try { colWidthCache = JSON.parse(localStorage.getItem("smp.colWidths") || "{}") || {}; } catch { colWidthCache = {}; }
  }
  return colWidthCache;
}
function saveColWidths(w) {
  colWidthCache = w;
  try { localStorage.setItem("smp.colWidths", JSON.stringify(w)); } catch {}
}

async function screenSongs(root, token) {
  S.selection.clear(); S.anchor = null;
  if (!S.songsCols) S.songsCols = ["num", "art", "title", "artist", "album", "genres", "year", "dur", "rating", "plays", "love", "added"];
  S.songs = { total: 0, cache: new Map(), fetched: new Set() };

  const tools = el("div", "songs-tools");
  const shuffle = el("button", "btn", icon("shuffle") + "Shuffle all");
  shuffle.addEventListener("click", async () => {
    const all = await IPC.call("library.tracks", { sort: S.songsSort + ":" + S.songsDir, offset: 0, limit: 50000 });
    if (all && all.items) playFromList(all.items.map((t) => t.id), Math.floor(Math.random() * all.items.length));
  });
  const colsBtn = el("button", "btn", icon("columns") + "Columns");
  colsBtn.addEventListener("click", columnPicker);
  const hint = el("span", "hint", "");
  tools.append(shuffle, colsBtn, hint);
  if (S.scan) hint.textContent = `Scanning: ${S.scan.done} of ${S.scan.total}`;

  const colWidths = loadColWidths();
  const applyColWidth = (elCell, c) => {
    elCell.dataset.col = c;
    if (colWidths[c]) elCell.style.flex = `0 0 ${colWidths[c]}px`;
  };
  const header = el("div", "tbl-head");
  const headMap = {};
  S.songsCols.forEach((c) => {
    const d = el("div");
    if (c === "art") { d.innerHTML = "&nbsp;"; d.dataset.col = "art"; d.style.flex = `0 0 ${colWidths.art || 34}px`; }
    else {
      const key = COL_SORT[c];
      const label = (SONG_COLS.find(([k]) => k === c) || [, c])[1] || "Title";
      const cls = { num: "c-num", dur: "c-dur", rating: "c-rate", plays: "c-plays", love: "c-love", added: "c-date", modified: "c-date", album: "c-album", title: "c-title", artist: "c-artist" }[c];
      if (cls) d.className = cls;
      if (MID_COLS.has(c)) d.classList.add("c-mid");
      applyColWidth(d, c);
      const on = key && S.songsSort === key;
      d.innerHTML = `<span class="h-label">${esc(label)}</span>${on ? '<span class="arrow">' + icon(S.songsDir === "asc" ? "chevron-up" : "chevron-down") + "</span>" : ""}`;
      if (key) {
        headMap[key] = d;
        d.classList.add("sortable");
        d.setAttribute("role", "button");
        d.setAttribute("aria-label", `Sort by ${c === "num" ? "track number" : label}${on ? `, ${S.songsDir === "asc" ? "ascending" : "descending"}` : ""}`);
        d.tabIndex = 0;
        d.addEventListener("keydown", (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); d.click(); } });
        d.addEventListener("click", (e) => {
          if (e.target.closest(".col-resizer")) return;
          if (S.songsSort === key) S.songsDir = S.songsDir === "asc" ? "desc" : "asc";
          else { S.songsSort = key; S.songsDir = (key === "dateAdded" || key === "dateModified" || key === "playCount" || key === "rating" || key === "love") ? "desc" : "asc"; }
          saveSongsSort();
          renderPage();
        });
        if (S.songsSort === key) d.classList.add("sort");
      }
    }
    /* every column gets a full-height line that drags its width */
    const grip = el("span", "col-resizer");
    grip.addEventListener("click", (e) => e.stopPropagation());
    grip.addEventListener("dblclick", (e) => {
      e.stopPropagation();
      delete colWidths[c];
      saveColWidths(colWidths);
      const reset = c === "art" ? "0 0 34px" : "";
      d.style.flex = reset;
      document.querySelectorAll(`#page .tbl-row > [data-col="${c}"]`).forEach((cell) => { cell.style.flex = reset; });
    });
    grip.addEventListener("pointerdown", (e) => {
      e.preventDefault();
      e.stopPropagation();
      grip.classList.add("dragging");
      grip.setPointerCapture(e.pointerId);
      const startX = e.clientX;
      const startW = d.getBoundingClientRect().width;
      const onMove = (ev) => {
        const w = Math.round(Math.min(640, Math.max(COL_MIN[c] || 44, startW + (ev.clientX - startX))));
        colWidths[c] = w;
        d.style.flex = `0 0 ${w}px`;
        document.querySelectorAll(`#page .tbl-row > [data-col="${c}"]`).forEach((cell) => { cell.style.flex = `0 0 ${w}px`; });
      };
      const onUp = () => {
        grip.classList.remove("dragging");
        grip.removeEventListener("pointermove", onMove);
        grip.removeEventListener("pointerup", onUp);
        grip.removeEventListener("pointercancel", onUp);
        saveColWidths(colWidths);
      };
      grip.addEventListener("pointermove", onMove);
      grip.addEventListener("pointerup", onUp);
      grip.addEventListener("pointercancel", onUp);
    });
    d.appendChild(grip);
    header.appendChild(d);
  });

  const scroll = el("div", "tbl-scroll");
  const spacer = el("div", "tbl-spacer");
  const layer = el("div", "tbl-layer");
  scroll.append(spacer, layer);
  root.className = "page noscroll";
  root.append(tools, header, scroll);

  const first = await ensureSongs(0, 80, token);
  if (token !== S.renderToken) return;
  S.songs.total = first.total;
  spacer.style.height = (first.total * ROW_H) + "px";

  /* Rows are kept and moved, never rebuilt, unless their song changed:
     rebuilding every frame reloaded each cover and made the list blink. */
  let built = new Map();
  const render = () => {
    const st = scroll.scrollTop, vh = scroll.clientHeight || 600;
    const i0 = Math.max(0, Math.floor(st / ROW_H) - 10);
    const i1 = Math.floor((st + vh) / ROW_H) + 10;
    const next = new Map();
    for (let i = i0; i <= Math.min(i1, S.songs.total - 1); i++) {
      const t = S.songs.cache.get(i);
      if (!t) { ensureSongs(i, i + 1, token); break; }
      /* A library refresh hands over fresh objects for the same songs, often
         one place lower when a song lands on top. Keep the row when its song
         reads the same and only move it, so a refresh touches nothing else on
         screen. Rebuilding every row blanked the lower half of the list for a
         frame (owner, 2026-12-03). */
      const prev = built.get(t.id);
      if (prev && (prev._t === t || prev._sig === JSON.stringify(t))) {
        prev._t = t;
        if (prev.dataset.i !== String(i)) prev.dataset.i = i;
        next.set(t.id, prev);
        continue;
      }
      next.set(t.id, Object.assign(songRow(t, i), { _sig: JSON.stringify(t) }));
    }
    layer.style.transform = `translateY(${i0 * ROW_H}px)`;
    const nodes = [...next.values()];
    const kids = layer.children;
    if (kids.length !== nodes.length || nodes.some((n, k) => kids[k] !== n)) layer.replaceChildren(...nodes);
    built = next;
    markKbd();
  };
  let raf = 0;
  scroll.addEventListener("scroll", () => { if (!raf) raf = requestAnimationFrame(() => { raf = 0; render(); }); });
  render();
  S.songsRender = render;
  /* A library change refreshes the rows in place, keeping the old ones on
     screen until the new ones arrive. */
  S.songsRefresh = async () => {
    const tk = S.renderToken;
    const fresh = { total: 0, cache: new Map(), fetched: new Set() };
    const i0 = Math.max(0, Math.floor(scroll.scrollTop / ROW_H) - 10);
    const pages = new Set([Math.floor(i0 / PAGE_N), Math.floor((i0 + 80) / PAGE_N)]);
    for (const pg of pages) {
      const res = await IPC.call("library.tracks", { sort: S.songsSort + ":" + S.songsDir, offset: pg * PAGE_N, limit: PAGE_N });
      if (tk !== S.renderToken) return;
      if (!res) continue;
      fresh.fetched.add(pg);
      fresh.total = res.total || 0;
      (res.items || []).forEach((t, k) => fresh.cache.set(pg * PAGE_N + k, t));
    }
    S.songs = fresh;
    spacer.style.height = (fresh.total * ROW_H) + "px";
    render();
  };
}
function songRow(t, i) {
  const r = el("div", "tbl-row");
  const colWidths = loadColWidths();
  r.dataset.id = t.id; r.dataset.i = i;
  if (S.selection.has(t.id)) r.classList.add("sel");
  r.classList.toggle("playing", S.player.track && S.player.track.id === t.id);
  for (const c of S.songsCols) {
    const d = el("div");
    d.dataset.col = c;
    if (colWidths[c]) d.style.flex = `0 0 ${colWidths[c]}px`;
    switch (c) {
      case "num": d.className = "c-num"; d.textContent = t.trackNo ?? "–"; break;
      case "art": {
        d.style.flex = `0 0 ${colWidths.art || 34}px`;
        if (t.artworkId) { const im = el("img", "art-mini"); im.decoding = "sync"; im.alt = ""; im.src = artSrc(t.artworkId); d.appendChild(im); }
        else d.innerHTML = icon("songs");
        break;
      }
      case "title": d.className = "c-title"; d.textContent = t.title; break;
      case "artist": d.className = "c-artist"; d.textContent = (t.artists || []).join(", "); break;
      case "album": d.className = "c-album"; d.textContent = t.album || ""; break;
      case "genres": d.textContent = (t.genres || []).join(", "); break;
      case "year": d.textContent = t.year || ""; break;
      case "dur": d.className = "c-dur"; d.textContent = fmtTime(t.duration); break;
      case "rating": {
        d.className = "c-rate";
        d.innerHTML = ratingStars(t.rating, true);
        d.addEventListener("click", (e) => {
          const star = e.target.closest(".star");
          if (!star) return;
          e.stopPropagation();
          const stars = [...d.querySelectorAll(".star")];
          const clicked = stars.indexOf(star) + 1;
          const t = r._t;
          const next = (t.rating || 0) === clicked ? 0 : clicked;
          t.rating = next;
          d.innerHTML = ratingStars(next, true);
          if (S.player.track && S.player.track.id === t.id) {
            S.player.track.rating = next;
            $("#rating").innerHTML = ratingStars(next, true);
          }
          setRating([t.id], next);
        });
        break;
      }
      case "plays": d.className = "c-plays"; d.textContent = fmtPlays(t.playCount); break;
      case "love": {
        d.className = "c-love";
        d.innerHTML = icon("heart", t.love ? "badge-love" : "badge-love off");
        d.addEventListener("click", (e) => {
          e.stopPropagation();
          const t = r._t;
          const next = !t.love;
          t.love = next;
          d.innerHTML = icon("heart", next ? "badge-love" : "badge-love off");
          if (S.player.track && S.player.track.id === t.id) {
            S.player.track.love = next;
            $("#loveBtn").classList.toggle("love-on", next);
          }
          setLove([t.id], next);
        });
        break;
      }
      case "added": d.className = "c-date"; d.textContent = fmtDate(t.dateAdded); break;
      case "modified": d.className = "c-date"; d.textContent = fmtDate(t.dateModified); break;
    }
    if (MID_COLS.has(c)) d.classList.add("c-mid");
    if (!d.firstElementChild) d.classList.add("c-text");
    r.appendChild(d);
  }
  /* handlers read the row's current song and place, because a refresh may
     keep this row and move it when songs land above it */
  r._t = t;
  r.addEventListener("click", (e) => songsClick(e, +r.dataset.i, r._t.id));
  r.addEventListener("dblclick", () => {
    if (enqueueByDefault()) { addToQueue([r._t.id]); return; }
    playFromList(null, +r.dataset.i);
  });
  r.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    const t = r._t, i = +r.dataset.i;
    if (!S.selection.has(t.id)) { S.selection.clear(); S.selection.add(t.id); S.anchor = i; markSelection(); }
    const ctx = { playlist: false };
    trackMenu([...S.selection], e.clientX, e.clientY, ctx);
  });
  return r;
}
function ratingStars(n, dim) {
  let out = "";
  for (let k = 1; k <= 5; k++) out += `<span class="star${k <= n ? " on" : ""}${dim ? " sm" : ""}">${icon("star")}</span>`;
  return out;
}
async function ensureSongs(from, to, token) {
  const firstPage = Math.floor(from / PAGE_N), lastPage = Math.floor(to / PAGE_N);
  let total = S.songs.total;
  for (let p = firstPage; p <= lastPage; p++) {
    if (S.songs.fetched.has(p)) continue;
    S.songs.fetched.add(p);
    const res = await IPC.call("library.tracks", { sort: S.songsSort + ":" + S.songsDir, offset: p * PAGE_N, limit: PAGE_N });
    if (token !== undefined && token !== S.renderToken) return { total: 0 };
    if (!res) { S.songs.fetched.delete(p); continue; }
    total = res.total || total;
    (res.items || []).forEach((t, k) => S.songs.cache.set(p * PAGE_N + k, t));
    if (S.songsRender) S.songsRender();
  }
  S.songs.total = total || S.songs.total;
  return { total: S.songs.total };
}
function songsClick(e, i, id) {
  if (e.shiftKey && S.anchor != null) {
    const a = Math.min(S.anchor, i), b = Math.max(S.anchor, i);
    S.selection.clear();
    for (let k = a; k <= b; k++) { const t = S.songs.cache.get(k); if (t) S.selection.add(t.id); }
  } else if (e.ctrlKey || e.metaKey) {
    if (S.selection.has(id)) S.selection.delete(id); else S.selection.add(id);
    S.anchor = i;
  } else {
    S.selection.clear(); S.selection.add(id); S.anchor = i;
  }
  markSelection();
}
function markSelection() {
  document.querySelectorAll("#page .tbl-row[data-id]").forEach((r) => {
    r.classList.toggle("sel", S.selection.has(Number(r.dataset.id)));
  });
}
/* ---------- keyboard row cursor (songs table and song lists) ----------
   Up and Down move a cursor row that wears the blue to mauve edge, Home, End,
   Page Up and Page Down jump, Enter and Space play it. On the songs table the
   cursor row is also the selection, and Shift extends it. */
const KB = { key: "", idx: -1 };
function markKbd() {
  document.querySelectorAll("#page .tbl-row.kbd, #page .row.kbd").forEach((r) => r.classList.remove("kbd"));
  if (KB.idx < 0) return;
  const r = document.querySelector("#page .tbl-scroll")
    ? document.querySelector(`#page .tbl-row[data-i="${KB.idx}"]`)
    : document.querySelectorAll("#page .row[data-id]")[KB.idx];
  if (r) r.classList.add("kbd");
}
function kbdKey(e) {
  if (!["ArrowDown", "ArrowUp", "Home", "End", "PageDown", "PageUp", "Enter", " "].includes(e.key)) return;
  if (e.ctrlKey || e.altKey || e.metaKey) return;
  if (popupTokenNow != null || S.mini || S.np || S.queueOpen || (S.online && S.online.open)) return;
  const t = e.target, tag = t && t.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable)) return;
  const act = e.key === "Enter" || e.key === " ";
  if (act && tag === "BUTTON") return;
  const scroll = document.querySelector("#page .tbl-scroll");
  const rows = scroll ? null : [...document.querySelectorAll("#page .row[data-id]")];
  const total = scroll ? S.songs.total : rows.length;
  if (!total) return;
  const pk = S.page + "|" + JSON.stringify(S.params || {});
  if (KB.key !== pk) { KB.key = pk; KB.idx = -1; }
  let i = KB.idx;
  if (i < 0 && scroll && S.anchor != null) i = S.anchor;
  if (act) {
    if (i < 0 || KB.idx < 0) return;
    if (scroll) {
      e.preventDefault();
      if (enqueueByDefault()) { const s = S.songs.cache.get(i); if (s) addToQueue([s.id]); }
      else playFromList(null, i);
    } else if (rows[i] && rows[i].classList.contains("kbd")) {
      e.preventDefault();
      rows[i].dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    }
    return;
  }
  const step = scroll ? Math.max(1, Math.floor((scroll.clientHeight || 300) / ROW_H) - 1) : 8;
  const from = Math.max(i, 0);
  if (e.key === "ArrowDown") i = i < 0 ? 0 : Math.min(total - 1, i + 1);
  else if (e.key === "ArrowUp") i = i < 0 ? 0 : Math.max(0, i - 1);
  else if (e.key === "Home") i = 0;
  else if (e.key === "End") i = total - 1;
  else if (e.key === "PageDown") i = Math.min(total - 1, from + step);
  else i = Math.max(0, from - step);
  e.preventDefault();
  KB.idx = i;
  if (scroll) {
    const top = i * ROW_H, st = scroll.scrollTop, vh = scroll.clientHeight || 600;
    if (top < st) scroll.scrollTop = top;
    else if (top + ROW_H > st + vh) scroll.scrollTop = top + ROW_H - vh;
    const s = S.songs.cache.get(i);
    if (s) {
      if (e.shiftKey && S.anchor != null) {
        const a = Math.min(S.anchor, i), b = Math.max(S.anchor, i);
        S.selection.clear();
        for (let k = a; k <= b; k++) { const x = S.songs.cache.get(k); if (x) S.selection.add(x.id); }
      } else { S.selection.clear(); S.selection.add(s.id); S.anchor = i; }
      markSelection();
    }
  } else if (rows[i]) {
    rows[i].scrollIntoView({ block: "nearest" });
  }
  markKbd();
}
/* Plays a list from one song. With no list it plays the songs table in its
   current order: the table only holds the rows seen so far, so when rows are
   missing the whole order is asked for, and the start is found by song. */
async function playFromList(trackIds, startIndex) {
  if (trackIds == null) {
    const want = S.songs.cache.get(startIndex);
    let ids = [];
    for (let k = 0; k < S.songs.total; k++) {
      const t = S.songs.cache.get(k);
      if (!t) { ids = null; break; }
      ids.push(t.id);
    }
    if (!ids) {
      const all = await IPC.call("library.tracks", { sort: S.songsSort + ":" + S.songsDir, offset: 0, limit: 50000 });
      ids = ((all && all.items) || []).map((t) => t.id);
    }
    const at = want ? ids.indexOf(want.id) : startIndex;
    trackIds = ids;
    startIndex = at >= 0 ? at : 0;
  }
  return IPC.call("player.play", { trackIds, startIndex: startIndex || 0 });
}
function columnPicker() {
  const opts = SONG_COLS.filter(([k]) => k !== "num");
  const body = `<div class="col-list" data-check-group="cols">${opts.map(([k, label]) => `
    <div class="col-opt ${S.songsCols.includes(k) ? "on" : ""}" data-check="${k}">
      <span class="box">${S.songsCols.includes(k) ? icon("check") : ""}</span><span>${esc(label || "Artwork")}</span>
    </div>`).join("")}</div>`;
  showDialog("Columns in the songs table", body, [
    { label: "Done", primary: true, fn: (vals) => {
      const picked = (vals && vals.cols) || [];
      const next = SONG_COLS.filter(([k]) => k === "num" || picked.includes(k)).map(([k]) => k);
      if (next.length > 2) { S.songsCols = next; renderPage(); }
    } },
  ]);
}

/* ---------- artist / album / genre pages ---------- */
async function screenArtist(root, token) {
  const name = S.params.name;
  root.appendChild(pageHead(name || "Artist", "Loading…"));
  const res = await IPC.call("library.artist", { name });
  if (token !== S.renderToken) return;
  root.innerHTML = "";
  if (!res) return root.appendChild(stateBox("error", "artists", "Artist not found", "The library moved on since you opened this page.", "Back", goBack));
  const banner = el("div", "banner");
  const art = artImg(artSrc(res.imageId || (res.albums && res.albums[0] && res.albums[0].artworkId)), "banner-art", "artists");
  banner.appendChild(art);
  const text = el("div", "banner-text");
  text.appendChild(el("span", "banner-tag", "Artist"));
  text.appendChild(el("div", "banner-name", esc(name)));
  const sub = el("div", "banner-sub");
  sub.innerHTML = `<span>${(res.albums || []).length} albums</span><span class="sep">·</span><span>${(res.tracks || []).length} songs</span>`;
  text.appendChild(sub);
  const actions = el("div", "banner-actions");
  const play = el("button", "btn primary", icon("play") + "Play");
  play.addEventListener("click", () => IPC.call("player.play", { artist: name }));
  const shuffle = el("button", "btn", icon("shuffle") + "Shuffle");
  shuffle.addEventListener("click", async () => {
    const ids = (res.tracks || []).map((t) => t.id);
    playFromList(ids, Math.floor(Math.random() * Math.max(1, ids.length)));
  });
  const radio = el("button", "btn", icon("radio") + "Radio");
  radio.addEventListener("click", () => IPC.call("player.radio", { artist: name }));
  actions.append(play, shuffle, radio);
  text.appendChild(actions);
  banner.appendChild(text);
  root.appendChild(banner);

  if (res.albums && res.albums.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Albums"));
    blk.appendChild(albumGrid(res.albums, token));
    root.appendChild(blk);
  }
  if (res.tracks && res.tracks.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Songs"));
    const rows = el("div", "rows");
    const ids = res.tracks.map((t) => t.id);
    res.tracks.forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids })));
    blk.appendChild(rows);
    root.appendChild(blk);
  }
}
async function screenAlbum(root, token) {
  const key = S.params.albumKey;
  const res = await IPC.call("library.album", { albumKey: key });
  if (token !== S.renderToken) return;
  if (!res || !res.album) return root.appendChild(stateBox("error", "albums", "Album not found", "The library moved on since you opened this page.", "Back", goBack));
  const a = res.album;
  root.innerHTML = "";
  const banner = el("div", "banner");
  banner.appendChild(artImg(artSrc(a.artworkId), "banner-art", "albums"));
  const text = el("div", "banner-text");
  text.appendChild(el("span", "banner-tag", "Album"));
  text.appendChild(el("div", "banner-name", esc(a.title || key)));
  const artist = (a.artists || a.albumArtists || [""])[0] || "";
  const sub = el("div", "banner-sub");
  sub.innerHTML = `<span class="lnk" data-artist="${esc(artist)}">${esc(artist)}</span>` +
    (a.year ? `<span class="sep">·</span><span>${esc(a.year)}</span>` : "") +
    `<span class="sep">·</span><span>${(res.tracks || []).length} songs</span>`;
  sub.querySelector(".lnk").addEventListener("click", () => artist && nav("artist", { name: artist }));
  text.appendChild(sub);
  const actions = el("div", "banner-actions");
  const play = el("button", "btn primary", icon("play") + "Play");
  play.addEventListener("click", () => playTracksOf(res.tracks || []));
  const shuffle = el("button", "btn", icon("shuffle") + "Shuffle");
  shuffle.addEventListener("click", () => {
    const ids = (res.tracks || []).map((t) => t.id);
    playFromList(ids, Math.floor(Math.random() * Math.max(1, ids.length)));
  });
  actions.append(play, shuffle);
  text.appendChild(actions);
  banner.appendChild(text);
  root.appendChild(banner);

  const rows = el("div", "rows block");
  const ids = (res.tracks || []).map((t) => t.id);
  (res.tracks || []).forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids, noAlbum: true })));
  root.appendChild(rows);
}
async function screenGenre(root, token) {
  const name = S.params.name;
  const albums = await IPC.call("library.albums", { sort: "artist", genre: name });
  const tracks = await IPC.call("library.tracks", { sort: "playCount:desc", offset: 0, limit: 10, filter: { genre: name } });
  if (token !== S.renderToken) return;
  root.innerHTML = "";
  const banner = el("div", "banner");
  const text = el("div", "banner-text");
  text.appendChild(el("span", "banner-tag", "Genre"));
  text.appendChild(el("div", "banner-name", esc(name)));
  const actions = el("div", "banner-actions");
  const play = el("button", "btn primary", icon("play") + "Play");
  play.addEventListener("click", () => IPC.call("player.play", { genre: name }));
  const radio = el("button", "btn", icon("radio") + "Radio");
  radio.addEventListener("click", () => IPC.call("player.radio", { genre: name }));
  actions.append(play, radio);
  text.appendChild(actions);
  banner.appendChild(text);
  root.appendChild(banner);
  if (albums && albums.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Albums"));
    blk.appendChild(albumGrid(albums, token));
    root.appendChild(blk);
  }
  if (tracks && tracks.items && tracks.items.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Top songs"));
    const rows = el("div", "rows");
    const ids = tracks.items.map((t) => t.id);
    tracks.items.forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids })));
    blk.appendChild(rows);
    root.appendChild(blk);
  }
}

/* ---------- playlists ---------- */
/* ---------- likes ---------- */
async function screenLikes(root, token) {
  const res = await IPC.call("library.loved", { sort: "artist" });
  if (token !== S.renderToken) return;
  const tracks = (res && res.items) || [];
  S.likes = tracks;
  const ids = tracks.map((t) => t.id);
  const play = el("button", "btn primary", icon("play") + "Play");
  play.addEventListener("click", () => playFromList(ids, 0));
  const shuf = el("button", "btn", icon("shuffle") + "Shuffle");
  shuf.addEventListener("click", () => playFromList(ids, Math.floor(Math.random() * ids.length)));
  play.disabled = shuf.disabled = !ids.length;
  root.appendChild(pageHead("Likes", `${tracks.length} ${tracks.length === 1 ? "song" : "songs"}`, [play, shuf]));
  if (!tracks.length) {
    root.appendChild(stateBox("info", "heart", "No liked songs yet",
      "Press the heart on a song, or right click it and choose Add to Likes.", "Go to songs", () => nav("songs")));
    return;
  }
  const rows = el("div", "rows");
  tracks.forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids })));
  root.appendChild(rows);
}

async function screenPlaylists(root, token) {
  const list = await loadPlaylists();
  if (token !== S.renderToken) return;
  root.appendChild(pageHead("Playlists", list.length ? list.length + " playlists" : ""));
  if (!list.length) {
    root.appendChild(stateBox("info", "playlists", "No playlists yet",
      "Make one, then right click any song to add it.", "New playlist", () => newPlaylistDialog()));
    return;
  }
  const wrap = el("div", "top-split");
  const left = el("div", "block--half");
  left.appendChild(el("div", "h2", "Your playlists"));
  const rows = el("div", "rows");
  list.forEach((p) => {
    const r = el("div", "row");
    r.style.cursor = "pointer";
    r.innerHTML = `${icon("playlists")}<div class="r-titles"><div class="r-name">${esc(p.name)}</div><div class="r-sub">${p.trackCount || 0} songs</div></div>`;
    r.addEventListener("click", () => nav("playlist", { path: p.path }));
    r.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      showMenu([
        { label: "Open", ic: "chevron-right", fn: () => nav("playlist", { path: p.path }) },
        { label: "Rename", ic: "edit", fn: () => renamePlaylist(p) },
        { label: "Delete", ic: "trash", fn: () => confirmPlaylistDelete(p) },
      ], e.clientX, e.clientY);
    });
    rows.appendChild(r);
  });
  left.appendChild(rows);
  const newBtn = el("button", "btn", icon("plus") + "New playlist");
  newBtn.addEventListener("click", () => newPlaylistDialog());
  left.appendChild(newBtn);
  wrap.appendChild(left);
  root.appendChild(wrap);
}
async function screenPlaylist(root, token) {
  const path = S.params.path;
  const list = S.playlists || [];
  const p = list.find((x) => x.path === path) || { name: path, path, trackCount: 0 };
  root.appendChild(pageHead(p.name, "Loading…"));
  const res = await IPC.call("playlists.tracks", { path });
  if (token !== S.renderToken) return;
  root.innerHTML = "";
  S.playlistsState = { current: p, tracks: res || [] };
  const tracks = res || [];
  const banner = el("div", "banner");
  const text = el("div", "banner-text");
  text.appendChild(el("span", "banner-tag", "Playlist"));
  text.appendChild(el("div", "banner-name", esc(p.name)));
  text.appendChild(el("div", "banner-sub", `${tracks.length} songs`));
  const actions = el("div", "banner-actions");
  const play = el("button", "btn primary", icon("play") + "Play");
  play.addEventListener("click", () => playTracksOf(tracks));
  const ren = el("button", "btn", icon("edit") + "Rename");
  ren.addEventListener("click", () => renamePlaylist(p));
  const del = el("button", "btn", icon("trash") + "Delete");
  del.addEventListener("click", () => confirmPlaylistDelete(p));
  actions.append(play, ren, del);
  text.appendChild(actions);
  banner.appendChild(text);
  root.appendChild(banner);
  if (!tracks.length) {
    root.appendChild(stateBox("info", "playlists", "This playlist is empty",
      "Right click songs in your library and choose Add to playlist.", "Back to playlists", () => nav("playlists")));
    return;
  }
  const rows = el("div", "rows");
  const ids = tracks.map((t) => t.id);
  tracks.forEach((t, i) => {
    const r = trackRow(t, { num: i + 1, listIds: ids, noAlbum: false, ctx: { playlist: true, indexes: [i] } });
    r.draggable = true;
    r.addEventListener("dragstart", (e) => { e.dataTransfer.setData("text/plain", String(i)); r.classList.add("dragging"); });
    r.addEventListener("dragend", () => r.classList.remove("dragging"));
    r.addEventListener("dragover", (e) => { e.preventDefault(); r.classList.add("sel"); });
    r.addEventListener("dragleave", () => r.classList.remove("sel"));
    r.addEventListener("drop", async (e) => {
      e.preventDefault();
      r.classList.remove("sel");
      const from = parseInt(e.dataTransfer.getData("text/plain"), 10);
      const to = i;
      if (isNaN(from) || from === to) return;
      await IPC.call("playlists.reorder", { path, from, to });
      refreshPlaylist(path);
    });
    rows.appendChild(r);
  });
  root.appendChild(rows);
}
function refreshPlaylist(path) { nav("playlist", { path }, true); }
async function renamePlaylist(p) {
  showDialog("Rename playlist",
    `<input class="txtbox" type="text" data-name="name" value="${esc(p.name)}" required spellcheck="false">`,
    [{ label: "Cancel" }, { label: "Rename", primary: true, fn: async (vals) => {
      const name = String((vals && vals.name) || "").trim();
      if (!name) return;
      await IPC.call("playlists.rename", { path: p.path, name });
      await loadPlaylists(); renderPage();
    } }]);
}
function confirmPlaylistDelete(p) {
  showDialog("Delete playlist", `<p>Delete "${esc(p.name)}"? Your songs stay in the library.</p>`,
    [{ label: "Cancel" }, { label: "Delete", primary: true, fn: async () => {
      await IPC.call("playlists.delete", { path: p.path }); await loadPlaylists(); nav("playlists");
    } }]);
}

/* ---------- folders ---------- */
async function screenFolders(root, token) {
  const folders = await IPC.call("library.folders");
  if (token !== S.renderToken) return;
  root.appendChild(pageHead("Folders", "The folders your music comes from"));
  const path = S.params.path;
  if (path) {
    const res = await IPC.call("library.folder", { path });
    if (token !== S.renderToken) return;
    const crumbs = el("div", "songs-tools");
    const up = el("button", "btn small", icon("chevron-left") + esc(path.split("\\").slice(-1)[0] || path));
    up.addEventListener("click", () => nav("folders"));
    crumbs.appendChild(up);
    root.appendChild(crumbs);
    if (res && res.subfolders && res.subfolders.length) {
      const rows = el("div", "folder-list");
      res.subfolders.forEach((sf) => {
        const r = el("div", "folder-row");
        const full = path.endsWith("\\") ? path + sf : path + "\\" + sf;
        r.innerHTML = `${icon("folders")}<span class="folder-path">${esc(sf)}</span>`;
        r.addEventListener("click", () => nav("folders", { path: full }, true));
        rows.appendChild(r);
      });
      root.appendChild(rows);
    }
    if (res && res.tracks && res.tracks.length) {
      const rows = el("div", "rows");
      const ids = res.tracks.map((t) => t.id);
      res.tracks.forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids })));
      root.appendChild(rows);
    }
    if ((!res || !res.subfolders || !res.subfolders.length) && (!res || !res.tracks || !res.tracks.length)) {
      root.appendChild(stateBox("info", "folders", "Empty folder", "No songs in this folder.", "Back", () => nav("folders")));
    }
    return;
  }
  const tools = el("div", "songs-tools");
  const add = el("button", "btn primary", icon("folderplus") + "Add a folder");
  add.addEventListener("click", async () => {
    const res = await IPC.call("library.addFolder", {});
    if (res && res.path) toast("ok", "Folder added", res.path);
    renderPage();
  });
  const scan = el("button", "btn", icon("sort") + "Rescan now");
  scan.addEventListener("click", async () => { await IPC.call("library.rescan", {}); toast("ok", "Rescan started", "New songs show up as they are found."); });
  tools.append(add, scan);
  root.appendChild(tools);
  if (!folders || !folders.length) {
    root.appendChild(stateBox("info", "folderplus", "No folders yet",
      "Add the folder where your music lives. Files there show up in the library, and new ones are picked up on their own.",
      "Add a folder", () => add.click()));
    return;
  }
  const rows = el("div", "folder-list");
  folders.forEach((f) => {
    const r = el("div", "folder-row");
    r.innerHTML = `${icon("folders")}<span class="folder-path">${esc(f.path || f.name)}</span>`;
    const tools2 = el("div", "folder-tools");
    const open = el("button", "iconbtn tiny", icon("chevron-right"));
    open.title = "Browse this folder";
    open.addEventListener("click", (e) => { e.stopPropagation(); nav("folders", { path: f.path }, true); });
    const rm = el("button", "iconbtn tiny", icon("trash"));
    rm.title = "Stop watching this folder";
    rm.addEventListener("click", async (e) => {
      e.stopPropagation();
      await IPC.call("library.removeFolder", { id: f.id });
      toast("ok", "Folder removed", "Its songs stay out of the library after the next scan.");
      renderPage();
    });
    tools2.append(open, rm);
    r.appendChild(tools2);
    rows.appendChild(r);
  });
  root.appendChild(rows);
}

/* ---------- search screen and online panel ---------- */
async function screenSearch(root, token) {
  const q = S.params.q || "";
  root.appendChild(pageHead(q ? `Results for "${q}"` : "Search", q ? "Your library and online" : "Type in the search box above, then press Enter"));
  if (!q) return;
  const lib = el("div", "search-lib");
  const onlineBlk = el("div", "block");
  const onlineHead = el("div", "h2 online-h2", "Online");
  const spin = el("span", "spin small" + (S.online.busy ? "" : " hidden"));
  spin.id = "searchOnlineSpin";
  onlineHead.appendChild(spin);
  const box = el("div", "online-page");
  box.id = "searchOnline";
  onlineBlk.append(onlineHead, box);
  root.append(lib, onlineBlk);
  renderOnlineInto(box);
  const res = await IPC.call("library.search", { q });
  if (token !== S.renderToken) return;
  if (!res || (!res.tracks.length && !res.albums.length && !res.artists.length)) {
    lib.appendChild(el("div", "online-note", "Nothing in your library matches. Online results are below."));
    return;
  }
  root = lib;
  if (res.tracks.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Songs"));
    const rows = el("div", "rows");
    const ids = res.tracks.map((t) => t.id);
    res.tracks.slice(0, 50).forEach((t, i) => rows.appendChild(trackRow(t, { num: i + 1, listIds: ids })));
    blk.appendChild(rows);
    root.appendChild(blk);
  }
  if (res.albums.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Albums"));
    blk.appendChild(albumGrid(res.albums, token));
    root.appendChild(blk);
  }
  if (res.artists.length) {
    const blk = el("div", "block");
    blk.appendChild(el("div", "h2", "Artists"));
    const g = el("div", "grid");
    res.artists.forEach((a) => g.appendChild(tile({
      name: a.name, sub: "", art: a.imageId || a.artworkId, icon: "artists",
      onOpen: () => nav("artist", { name: a.name }), onPlay: () => IPC.call("player.play", { artist: a.name }),
    })));
    blk.appendChild(g);
    root.appendChild(blk);
  }
}

let onlineTimer = 0;
function onSearchInput() {
  const inp = $("#searchInput");
  const q = inp.value.trim();
  $("#searchClear").classList.toggle("hidden", !q);
  $("#searchBox").classList.toggle("has-text", !!q);
  if (!q) { clearSearchResults(); return; }
  clearTimeout(onlineTimer);
  onlineTimer = setTimeout(() => {
    runOnlineSearch(q);
    // On the results page, typing updates the page instead of opening the panel.
    if (S.page === "search") nav("search", { q }, true);
  }, 350);
}
// Enter opens the full results page: library and online, like Dopamine's.
function openSearchPage() {
  const q = $("#searchInput").value.trim();
  if (!q) return;
  clearTimeout(onlineTimer);
  closeOnline();
  if (S.page === "search") {
    if (S.params.q !== q) nav("search", { q }, true);
  } else {
    nav("search", { q });
  }
  if (S.online.q !== q) runOnlineSearch(q);
}
function clearSearchResults() {
  clearTimeout(onlineTimer);
  S.online.q = "";
  S.online.soulseek = []; S.online.albums = []; S.online.youtube = [];
  if (S.page === "search") nav("search", { q: "" }, true);
  closeOnline();
}
function clearSearch() {
  $("#searchInput").value = "";
  $("#searchClear").classList.add("hidden");
  $("#searchBox").classList.remove("has-text");
  clearSearchResults();
  goBack();
}
async function runOnlineSearch(q) {
  S.online.q = q;
  S.online.busy = true;
  S.online.peersProblem = "";
  S.online.failed = false;
  S.online.soulseek = []; S.online.albums = []; S.online.youtube = [];
  setOnlineSpin();
  if (S.page !== "search") openOnline();
  renderOnline();
  const res = await IPC.call("online.search", { q });
  if (res === null && S.online.q === q) {
    S.online.busy = false;
    S.online.failed = true;
    setOnlineSpin();
    renderOnline();
  }
}
function setOnlineSpin() {
  $("#onlineSpin").classList.toggle("hidden", !S.online.busy);
  const s = document.getElementById("searchOnlineSpin");
  if (s) s.classList.toggle("hidden", !S.online.busy);
}
function openOnline() {
  S.online.open = true;
  ensureUnderlay("#onlinePanel", ".online-underlay");
  openPop($("#onlinePanel"), "right");
}
function closeOnline() {
  if (!S.online.open) return;
  S.online.open = false;
  closePop($("#onlinePanel"), "right");
  const u = document.querySelector(".online-underlay");
  if (u) closePop(u, "right", true);
}
function ensureUnderlay(panelSel, cls) {
  const panel = $(panelSel);
  if (document.querySelector(cls)) return;
  const u = el("div", cls.slice(1) + " anim-in-right");
  const pr = () => { const a = panel.getBoundingClientRect(), b = u.getBoundingClientRect(); return Math.abs(a.top - b.top) < 2 && Math.abs(a.width - b.width) < 2; };
  document.body.appendChild(u);
  u.getBoundingClientRect(); pr();
}
// Rows are kept and updated in place, keyed by resultId. Rebuilding them on
// every results or progress push restarted their fade and made hover pulse.
function renderOnline() {
  if (S.online.open) renderOnlineInto($("#onlineBody"));
  const page = document.getElementById("searchOnline");
  if (page) renderOnlineInto(page);
}
function keepNode(body, key, make) {
  if (!body._nodes) body._nodes = new Map();
  let n = body._nodes.get(key);
  if (!n) { n = make(); body._nodes.set(key, n); }
  return n;
}
function syncChildren(parent, want) {
  want.forEach((n, i) => { if (parent.children[i] !== n) parent.insertBefore(n, parent.children[i] || null); });
  while (parent.children.length > want.length) parent.lastChild.remove();
}
function renderOnlineInto(body) {
  const old = body._rows || new Map();
  const next = new Map();
  const want = [];
  const groups = [["Soulseek", S.online.soulseek], ["Albums", S.online.albums], ["YouTube", S.online.youtube]];
  groups.forEach(([label, items]) => {
    if (!items || !items.length) return;
    want.push(keepNode(body, "sec:" + label, () => el("div", "online-section", label)));
    const rows = keepNode(body, "rows:" + label, () => el("div", "rows"));
    syncChildren(rows, items.map((it) => {
      let r = old.get(it.resultId);
      if (r) updateOnlineRow(r, it); else r = onlineRow(it);
      next.set(it.resultId, r);
      return r;
    }));
    want.push(rows);
  });
  body._rows = next;
  if (S.online.peersProblem) {
    const t = S.online.peersProblem;
    want.push(keepNode(body, "note:" + t, () => el("div", "online-note", esc(t))));
  }
  if (!next.size) {
    if (S.online.failed) {
      want.push(keepNode(body, "failed", () => stateBox("error", "warning", "Could not reach the online sources",
        "slskd or the video search did not answer. Check they are running, then search again.", "Try again", () => runOnlineSearch(S.online.q))));
    } else if (S.online.busy || !S.online.q) {
      want.push(keepNode(body, "busy", () => el("div", "online-note", "Looking online…")));
    } else {
      want.push(keepNode(body, "none", () => stateBox("info", "stream", "Nothing found",
        "No online results for this search. Try different words.")));
    }
  }
  syncChildren(body, want);
}
function onlineSub(it) {
  const len = typeof it.duration === "number" ? (it.duration > 0 ? fmtTime(it.duration) : "") : (it.duration || "");
  return [it.artist, it.album, it.user, len].filter(Boolean).map(esc).join('<span class="sep">·</span>');
}
function onlineRow(it) {
  const r = el("div", "row online-row");
  r._it = it;
  const art = artImg(it.artUrl || artSrc(it.artworkId), "r-art", it.kind === "album" ? "albums" : "songs");
  r._art = art;
  r._artUrl = it.artUrl || "";
  const titles = el("div", "r-titles");
  titles.appendChild(el("div", "r-name", esc(it.title || it.name || "?")));
  const sub = el("div", "r-sub");
  sub.innerHTML = onlineSub(it);
  r._sub = sub;
  titles.appendChild(sub);
  if (it.bitrate || it.lossless) {
    const chip = el("span", "qchip" + (it.lossless ? " lossless" : ""), esc(it.lossless ? "lossless" : it.bitrate + " kbps"));
    r.append(art, titles, chip);
  } else r.append(art, titles);
  const icons = el("div", "r-icons");
  const play = el("button", "iconbtn", icon("stream"));
  play.title = "Stream now";
  play.addEventListener("click", () => IPC.call("online.stream", { resultId: r._it.resultId }));
  const get = el("button", "iconbtn");
  r._get = get;
  paintDownload(r);
  get.addEventListener("click", async () => {
    const rid = r._it.resultId;
    if (S.downloads.get(rid)) return;
    S.downloads.set(rid, { jobId: null, pct: -1, state: "starting" });
    renderOnline();
    const res = await IPC.call("online.download", { resultId: rid });
    if (res && res.jobId) {
      const d = S.downloads.get(rid);
      if (d && d.state === "starting") { d.jobId = res.jobId; d.state = "running"; }
    } else {
      S.downloads.delete(rid);
      toast("error", "Download did not start", (res && res.error) || "The source did not answer.");
    }
    renderOnline();
  });
  icons.append(play, get);
  r.appendChild(icons);
  r.addEventListener("dblclick", () => IPC.call("online.stream", { resultId: r._it.resultId }));
  return r;
}
function updateOnlineRow(r, it) {
  r._it = it;
  const sub = onlineSub(it);
  if (r._sub.innerHTML !== sub) r._sub.innerHTML = sub;
  if (it.artUrl && it.artUrl !== r._artUrl) {
    r._artUrl = it.artUrl;
    const art = artImg(it.artUrl, "r-art", it.kind === "album" ? "albums" : "songs");
    r._art.replaceWith(art);
    r._art = art;
  }
  paintDownload(r);
}
// Only touches the button when its look really changes, so a spinner never restarts.
function paintDownload(r) {
  const get = r._get;
  const d = S.downloads.get(r._it.resultId);
  let look = "idle";
  if (d && d.state === "done") look = "done";
  else if (d && d.pct > 0) look = "pct:" + d.pct;
  else if (d) look = "wait";
  if (get._look === look) return;
  get._look = look;
  get.classList.toggle("on", look !== "idle");
  if (look === "idle") { get.innerHTML = icon("download"); get.title = "Download"; }
  else if (look === "done") { get.innerHTML = icon("check"); get.title = "Downloaded"; }
  else if (look === "wait") { get.innerHTML = ""; get.appendChild(el("span", "spin small")); get.title = (d && d.label) || "Asking for it"; }
  else { get.innerHTML = `<span class="percent">${d.pct}%</span>`; get.title = (d && d.label) || "Downloading"; }
}

/* ---------- queue drawer ---------- */
async function toggleQueue(force) {
  const want = force != null ? force : !S.queueOpen;
  if (want === S.queueOpen) return;
  S.queueOpen = want;
  $("#queueBtn").classList.toggle("on", S.queueOpen);
  if (S.queueOpen) {
    await renderQueue();
    ensureUnderlay("#queueDrawer", ".drawer-underlay");
    openPop($("#queueDrawer"), "right");
  } else {
    closePop($("#queueDrawer"), "right");
    const u = document.querySelector(".drawer-underlay");
    if (u) closePop(u, "right", true);
  }
}
async function renderQueue() {
  const res = await IPC.call("player.queue", {});
  if (!res) return;
  S.queue = res;
  $("#queueCount").textContent = res.items.length ? res.items.length + " songs" : "";
  const body = $("#queueBody");
  body.innerHTML = "";
  if (!res.items.length) {
    body.appendChild(stateBox("info", "list", "The queue is empty", "Songs you play next land here.", null));
    return;
  }
  res.items.forEach((t, i) => {
    const r = el("div", "row");
    r.classList.toggle("playing", i === res.index);
    r.draggable = true;
    r.innerHTML = `<div class="r-num">${i + 1}</div>
      <div class="r-titles"><div class="r-name">${esc(t.title)}</div><div class="r-sub">${esc((t.artists || []).join(", "))}</div></div>
      <div class="r-meta">${fmtTime(t.duration)}</div>`;
    r.addEventListener("dblclick", () => IPC.call("player.play", { trackIds: res.items.map((x) => x.id), startIndex: i }));
    r.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      showMenu([
        { label: "Play now", ic: "play", fn: () => IPC.call("player.play", { trackIds: res.items.map((x) => x.id), startIndex: i }) },
        { label: "Remove from queue", ic: "x", fn: async () => { await IPC.call("player.queueRemove", { indexes: [i] }); renderQueue(); } },
      ], e.clientX, e.clientY);
    });
    r.addEventListener("dragstart", (e) => e.dataTransfer.setData("text/plain", String(i)));
    r.addEventListener("dragover", (e) => e.preventDefault());
    r.addEventListener("drop", async (e) => {
      e.preventDefault();
      const from = parseInt(e.dataTransfer.getData("text/plain"), 10);
      if (!isNaN(from) && from !== i) { await IPC.call("player.queueMove", { from, to: i }); renderQueue(); }
    });
    body.appendChild(r);
  });
}

function enqueueByDefault() {
  return !!(S.settings && S.settings.behaviour && S.settings.behaviour.enqueueByDefault);
}
function addToQueue(ids) {
  IPC.call("player.queueAdd", { trackIds: ids })
    .then(() => toast("ok", songsLabel(ids), "Added to the queue", { art: songsArt(ids), ic: "queueadd" }))
    .catch(() => {});
}

/* The songs sort lives with the other settings, so it is still there after a restart. */
function loadSongsSort() {
  const v = S.settings && S.settings.behaviour && S.settings.behaviour.songsSort;
  if (typeof v !== "string") return;
  const [key, dir] = v.split(":");
  if (!Object.values(COL_SORT).includes(key) || !(dir === "asc" || dir === "desc")) return;
  S.songsSort = key;
  S.songsDir = dir;
}
function saveSongsSort() {
  if (!S.settings) return;
  setSetting("behaviour.songsSort", S.songsSort + ":" + S.songsDir);
}

/* ---------- settings screen ---------- */
function setSetting(key, value) {
  const keys = key.split(".");
  let o = S.settings;
  for (let i = 0; i < keys.length - 1; i++) { o[keys[i]] = o[keys[i]] || {}; o = o[keys[i]]; }
  o[keys[keys.length - 1]] = value;
  IPC.call("settings.set", { key, value });
  applySettings();
}
function mkToggle(get, set) {
  const t = el("button", "tog" + (get() ? " on" : ""));
  t.setAttribute("role", "switch");
  t.setAttribute("aria-checked", String(!!get()));
  t.title = get() ? "On" : "Off";
  t.addEventListener("click", () => { const v = !get(); set(v); t.classList.toggle("on", v); t.setAttribute("aria-checked", String(v)); t.title = v ? "On" : "Off"; });
  return t;
}
function mkCombo(options, get, set, width) {
  const c = el("button", "combo");
  c.style.minWidth = (width || 150) + "px";
  const label = () => { const g = get(); const o = options.find((o) => o.value === g); c.textContent = o ? o.label : (options[0] ? options[0].label : ""); c.title = c.textContent; };
  label();
  c.refresh = label;
  c.addEventListener("click", () => {
    showListbox(c, options.map((o) => o.label), c.textContent, (picked) => {
      const o = options.find((o) => o.label === picked);
      if (o) { set(o.value); label(); }
    }, () => c.classList.remove("open"));
    c.classList.add("open");
  });
  return c;
}
function mkSlider(min, max, step, get, set, suffix, fmt) {
  const show = fmt || ((v) => v + (suffix || ""));
  const s = el("input", "sliderbox");
  s.type = "range"; s.min = min; s.max = max; s.step = step; s.value = get();
  const out = el("span", "r-meta", esc(show(get())));
  s.addEventListener("input", () => { out.textContent = show(parseFloat(s.value)); });
  s.addEventListener("change", () => set(parseFloat(s.value)));
  const wrap = el("span", "sctl");
  wrap.append(s, out);
  return wrap;
}
function mkText(value, placeholder, onSave, opts) {
  const box = el("input", "txtbox" + ((opts && opts.cls) ? " " + opts.cls : ""));
  box.type = (opts && opts.type) || "text";
  box.value = value || "";
  box.placeholder = placeholder || "";
  box.spellcheck = false;
  box.autocomplete = "off";
  if (opts && opts.label) box.setAttribute("aria-label", opts.label);
  box.addEventListener("change", () => onSave(box.value.trim(), box));
  box.addEventListener("keydown", (e) => { if (e.key === "Enter") box.blur(); });
  return box;
}
function srow(name, why, ctl) {
  const r = el("div", "srow");
  const l = el("div", "slabel");
  l.appendChild(el("div", "name", esc(name)));
  if (why) l.appendChild(el("div", "why", esc(why)));
  r.append(l, ctl);
  return r;
}
const EQ_BANDS = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
const EQ_PRESETS = [
  ["Flat", [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]],
  ["Bass boost", [6, 5, 4, 2, 0, 0, 0, 0, 0, 0]],
  ["Treble boost", [0, 0, 0, 0, 0, 1, 2, 4, 5, 6]],
  ["Vocal", [-2, -1, 0, 2, 4, 4, 3, 1, 0, -1]],
  ["Loudness", [5, 4, 2, 0, -1, -1, 0, 2, 4, 5]],
  ["Warm", [3, 3, 2, 1, 0, 0, -1, -1, -2, -2]],
];
async function screenSettings(root, token) {
  if (!S.settings) S.settings = (await IPC.call("settings.get")) || {};
  if (token !== S.renderToken) return;
  const [devices, info] = await Promise.all([
    IPC.call("devices.list").catch(() => []),
    IPC.call("app.info").catch(() => null),
  ]);
  if (token !== S.renderToken) return;
  const st = S.settings;
  const wrap = el("div", "settings-wrap");
  wrap.appendChild(pageHead("Settings", "Everything stays on this computer"));
  const sec = (title, desc) => {
    const s = el("section", "settings-section");
    s.appendChild(el("h3", "", esc(title)));
    if (desc) s.appendChild(el("p", "desc", esc(desc)));
    wrap.appendChild(s);
    return s;
  };
  const ap0 = st.appearance || {};
  const b = st.behaviour || {};

  /* appearance */
  const ap = sec("Appearance", "Dark only, the way the app is meant to look.");
  ap.appendChild(srow("Font", "Used across the whole app", mkCombo(
    ["FiraCode Nerd Font", "Fira Code", "Segoe UI", "Consolas", "Cascadia Code"].map((f) => ({ label: f, value: f })),
    () => ap0.fontFamily || "FiraCode Nerd Font",
    (v) => setSetting("appearance.fontFamily", v), 196)));
  ap.appendChild(srow("Font weight", "How thick the letters are", mkCombo(
    [[400, "Regular"], [500, "Medium"], [600, "Semi bold"], [700, "Bold"]].map(([w, l]) => ({ label: l, value: w })),
    () => Number((st.appearance || {}).fontWeight) || 500,
    (v) => setSetting("appearance.fontWeight", v), 196)));
  ap.appendChild(srow("Blur amount", "How strong the frosted glass is", mkSlider(16, 30, 1,
    () => ap0.blur || 22, (v) => setSetting("appearance.blur", v), " px")));
  ap.appendChild(srow("Zoom", "Ctrl with plus, minus or 0", mkSlider(50, 200, 10,
    () => Math.round(zoomNow() * 100), (v) => setZoom(v / 100), "%")));
  ap.appendChild(srow("Title bar", "Windows bar or the app's own bar", mkCombo(
    [{ label: "Windows title bar", value: "native" }, { label: "App's own bar", value: "app" }],
    () => ((st.appearance || {}).titleBar === "app" ? "app" : "native"),
    (v) => setSetting("appearance.titleBar", v), 196)));
  ap.appendChild(srow("Show artwork", "Cover art in lists and rows", mkToggle(() => b.showArtwork !== false, (v) => setSetting("behaviour.showArtwork", v))));

  /* colours */
  const co = sec("Colours", "The accent on edges, hovers and highlights. Pick a preset or set your own.");
  const presetRow = el("div", "swatches");
  const advanced = [];
  const paintPresets = () => {
    const c = colorsNow();
    presetRow.querySelectorAll(".swatch").forEach((x) => x.classList.toggle("on", x.dataset.preset === c.preset));
    advanced.forEach((f) => f());
  };
  const saveColors = (patch) => {
    setSetting("appearance.colors", Object.assign(colorsNow(), patch));
    paintPresets();
  };
  COLOR_PRESETS.forEach(([id, label, from, to]) => {
    const x = el("button", "swatch");
    x.dataset.preset = id;
    x.title = label;
    x.setAttribute("aria-label", label);
    x.style.setProperty("--sw", `linear-gradient(135deg, ${from}, ${to})`);
    x.addEventListener("click", () => saveColors({ preset: id, from, to }));
    presetRow.appendChild(x);
  });
  co.appendChild(srow("Preset", "Blue to mauve is the default", presetRow));
  const hexField = (key, label) => {
    const w = el("span", "sctl hexfield");
    const chip = el("span", "hexchip");
    const box = el("input", "txtbox hexbox");
    box.maxLength = 7;
    box.spellcheck = false;
    box.setAttribute("aria-label", label);
    const paint = () => { const v = colorsNow()[key]; box.value = v.toUpperCase(); chip.style.setProperty("--chip", v); box.classList.remove("bad"); };
    paint();
    advanced.push(paint);
    box.addEventListener("change", () => {
      let v = box.value.trim();
      if (v && v[0] !== "#") v = "#" + v;
      if (!HEX.test(v)) { box.classList.add("bad"); return; }
      saveColors({ [key]: v.toUpperCase(), preset: "custom" });
    });
    w.append(chip, box);
    return w;
  };
  co.appendChild(el("div", "ssub", "Your own colours"));
  co.appendChild(srow("Gradient start", "The first colour of every edge and hover", hexField("from", "Gradient start colour")));
  co.appendChild(srow("Gradient end", "The second colour of every edge and hover", hexField("to", "Gradient end colour")));
  co.appendChild(srow("Fill", "The dark colour behind docks and fields", hexField("fill", "Fill colour")));
  const glassSl = mkSlider(20, 100, 5, () => colorsNow().glass, (v) => saveColors({ glass: v }), "%");
  advanced.push(() => { const i = glassSl.querySelector("input"); const o = glassSl.querySelector(".r-meta"); i.value = colorsNow().glass; o.textContent = colorsNow().glass + "%"; });
  co.appendChild(srow("Glass strength", "How much the window frosts what sits behind it", glassSl));
  const reset = el("button", "btn small", "Reset colours");
  reset.addEventListener("click", () => saveColors(Object.assign({}, COLOR_DEFAULT)));
  co.appendChild(srow("Start again", "Back to blue to mauve and the default glass", reset));
  paintPresets();

  /* playbar layout */
  const pl = sec("Play bar layout", "Where each group sits. Picking a taken spot swaps the two.");
  const spots = [{ label: "Left", value: "left" }, { label: "Middle", value: "middle" }, { label: "Right", value: "right" }];
  const barCombos = [];
  [["np", "Song info", "Artwork, title, heart and stars"], ["controls", "Play controls", "Shuffle, back, play, next and loop"], ["utils", "Volume and extras", "Sleep, speed, volume, queue and mini player"]].forEach(([g, name, why]) => {
    const c = mkCombo(spots, () => barLayoutNow()[g], (v) => {
      setBarSlot(g, v);
      barCombos.forEach((oc) => oc.refresh());
    }, 120);
    barCombos.push(c);
    pl.appendChild(srow(name, why, c));
  });

  /* motion */
  const mo = sec("Open and close animation", "Every panel, menu and dialog fades and slides when it opens and closes.");
  const m = st.motion || {};
  mo.appendChild(srow("Animation", "Turn all open and close motion on or off", mkToggle(
    () => m.enabled !== false, (v) => setSetting("motion.enabled", v))));
  mo.appendChild(srow("Speed", "Follows the speed the rest of your apps use", mkCombo(
    [["follow", "Follow the global speed"], ["veryquick", "Very quick"], ["quick", "Quick"], ["normal", "Normal"], ["relaxed", "Relaxed"], ["slow", "Slow"]]
      .map(([v, l]) => ({ label: l, value: v })),
    () => m.speed || "follow", (v) => setSetting("motion.speed", v), 200)));
  mo.appendChild(el("div", "ssub", "Where it plays"));
  [["windows", "Main window"], ["menus", "Menus and right-click menus"], ["tooltips", "Tooltips"], ["toasts", "Pop-up messages"], ["dialogs", "Dialogs"], ["panels", "Side panels and drawers"], ["pages", "Page changes"]].forEach(([k, label]) => {
    mo.appendChild(srow(label, "", mkToggle(
      () => (m.surfaces || {})[k] !== false, (v) => {
        const s = Object.assign({}, m.surfaces || {}); s[k] = v;
        m.surfaces = s;
        setSetting("motion.surfaces", s);
      })));
  });

  /* playback */
  const pb = sec("Playback", "How songs start, end and flow into each other.");
  pb.appendChild(srow("Gapless", "No silence between songs in an album", mkToggle(() => b.gapless !== false, (v) => setSetting("behaviour.gapless", v))));
  pb.appendChild(srow("Crossfade", "Blend the end of one song into the next", mkSlider(0, 12, 1, () => b.crossfade || 0, (v) => setSetting("behaviour.crossfade", v), "", (v) => (v ? v + " s" : "Off"))));
  pb.appendChild(srow("Fade when playing or pausing", "Ease the volume in and out when you start or pause", mkToggle(() => !!b.playbackFades, (v) => setSetting("behaviour.playbackFades", v))));
  pb.appendChild(srow("Even out loudness", "Uses the loudness saved in each file", mkCombo(
    [{ label: "Off", value: "off" }, { label: "Per song", value: "track" }, { label: "Per album", value: "album" }],
    () => (["track", "album"].includes(st.replaygain) ? st.replaygain : "off"),
    (v) => setSetting("replaygain", v), 120)));
  pb.appendChild(srow("Loudness boost", "Raise or lower every song after evening out", mkSlider(-15, 15, 1,
    () => st.preamp_db || 0, (v) => setSetting("preamp_db", v), "", (v) => (v > 0 ? "+" : "") + v + " dB")));
  pb.appendChild(srow("Remember playback", "Keep the queue and position after a restart", mkToggle(() => b.rememberPlayback !== false, (v) => setSetting("behaviour.rememberPlayback", v))));
  pb.appendChild(srow("Add to queue on double click", "Instead of playing the song straight away", mkToggle(() => b.enqueueByDefault, (v) => setSetting("behaviour.enqueueByDefault", v))));

  /* sound */
  const so = sec("Sound", "Where the sound goes and how it is shaped.");
  const devList = Array.isArray(devices) ? devices : [];
  const sysDefault = devList.find((d) => d.default);
  const devOpts = [{ label: sysDefault ? "System default (" + sysDefault.name + ")" : "System default", value: "" }]
    .concat(devList.map((d) => ({ label: d.name, value: d.id })));
  so.appendChild(srow("Output device", "Follows Windows unless you pick one", mkCombo(devOpts,
    () => { const cur = (st.advanced || {}).outputDevice; return devList.some((d) => d.id === cur) ? cur : ""; },
    (v) => {
      setSetting("advanced.outputDevice", v);
      const d = devList.find((x) => x.id === v);
      IPC.call("devices.set", { id: v, name: d ? d.name : null });
    }, 260)));
  const eq = st.eq || (st.eq = {});
  const gains = (Array.isArray(eq.gains) && eq.gains.length === 10) ? eq.gains.slice() : new Array(10).fill(0);
  const eqSend = (enabled, preset) => {
    eq.enabled = enabled; eq.preset = preset; eq.gains = gains.slice();
    IPC.call("eq.set", { enabled, preset, gains: gains.slice() });
  };
  const bandBox = el("div", "eq-bands");
  const bandInputs = [];
  EQ_BANDS.forEach((label, i) => {
    const cell = el("div", "eq-band");
    const s = el("input", "sliderbox");
    s.type = "range"; s.min = -12; s.max = 12; s.step = 1; s.value = gains[i] || 0;
    s.setAttribute("aria-label", label + " hertz");
    const out = el("span", "eq-val", (gains[i] > 0 ? "+" : "") + (gains[i] || 0));
    s.addEventListener("input", () => { const v = parseFloat(s.value); out.textContent = (v > 0 ? "+" : "") + v; });
    s.addEventListener("change", () => {
      gains[i] = parseFloat(s.value);
      eqSend(true, "Custom");
      presetCombo.refresh();
    });
    bandInputs.push([s, out]);
    cell.append(el("span", "eq-hz", esc(label)), s, out);
    bandBox.appendChild(cell);
  });
  const presetCombo = mkCombo(
    EQ_PRESETS.map(([n]) => ({ label: n, value: n })).concat([{ label: "Your own", value: "Custom" }]),
    () => { const m = EQ_PRESETS.find(([n]) => n.toLowerCase() === String(eq.preset || "").toLowerCase()); return m ? m[0] : "Custom"; },
    (v) => {
      const p = EQ_PRESETS.find(([n]) => n === v);
      if (!p) return;
      p[1].forEach((g, i) => { gains[i] = g; bandInputs[i][0].value = g; bandInputs[i][1].textContent = (g > 0 ? "+" : "") + g; });
      eqSend(true, v);
    }, 150);
  const presetRowEl = srow("Equaliser preset", "Pick a shape, or drag the bands below", presetCombo);
  const showEq = (on) => { presetRowEl.hidden = !on; bandBox.hidden = !on; };
  so.appendChild(srow("Equaliser", "Ten bands, from deep bass to shimmer", mkToggle(() => !!eq.enabled, (v) => {
    eqSend(v, eq.preset || "Flat");
    showEq(v);
  })));
  so.append(presetRowEl, bandBox);
  showEq(!!eq.enabled);

  /* window and tray */
  const wi = sec("Window and tray", "What happens when you close, minimise or start the computer.");
  wi.appendChild(srow("Start with Windows", "Opens quietly in the tray when you sign in", mkToggle(() => !!st._startup, (v) => {
    st._startup = v;
    IPC.call("app.startup", { on: v }).catch(() => { st._startup = !v; toast("error", "Could not change start up", "Windows said no. Try again in a moment."); renderPage(); });
  })));
  wi.appendChild(srow("Start hidden", "Open in the tray instead of on screen", mkToggle(() => !!st.start_hidden, (v) => setSetting("start_hidden", v))));
  wi.appendChild(srow("Close to the tray", "The close button hides the window and music keeps playing", mkToggle(() => !!st.close_to_tray, (v) => setSetting("close_to_tray", v))));
  wi.appendChild(srow("Minimise to the tray", "Minimising hides the window instead of leaving it on the taskbar", mkToggle(() => !!st.minimize_to_tray, (v) => setSetting("minimize_to_tray", v))));

  /* listening and sharing */
  const sh = sec("Listening history and Discord", "Share what you play. Nothing is sent until you turn it on.");
  sh.appendChild(srow("Send listens to Last.fm", "Uses the saved Last.fm session", mkToggle(() => b.scrobbleLastfm ?? b.scrobble ?? false, (v) => setSetting("behaviour.scrobbleLastfm", v))));
  sh.appendChild(srow("Send listens to ListenBrainz", "Uses the token below", mkToggle(() => b.scrobbleListenbrainz ?? b.scrobble ?? false, (v) => setSetting("behaviour.scrobbleListenbrainz", v))));
  const lbBox = mkText("", st.listenbrainzSaved ? "Saved. Paste to replace" : "Paste your ListenBrainz token", (v, box) => {
    if (!v) return;
    IPC.call("settings.set", { key: "listenbrainz_token", value: v });
    st.listenbrainzSaved = true;
    box.value = "";
    box.placeholder = "Saved. Paste to replace";
    toast("ok", "ListenBrainz token saved", "Listens go to your profile from the next song.");
  }, { type: "password", label: "ListenBrainz token", cls: "wide" });
  sh.appendChild(srow("ListenBrainz token", "From your ListenBrainz profile page", lbBox));
  sh.appendChild(el("div", "ssub", "Discord"));
  sh.appendChild(srow("Show what you play on Discord", "The song, artist, cover and time left, on your profile", mkToggle(() => st.discord_enabled, (v) => setSetting("discord_enabled", v))));

  /* online */
  const on = sec("Online", "Search further than your library and bring songs in.");
  const o = st.online || {};
  on.appendChild(srow("Soulseek search", "Needs slskd running on this computer", mkToggle(() => o.slskd !== false, (v) => setSetting("online.slskd", v))));
  on.appendChild(srow("Soulseek address", "Where slskd listens", mkText(o.slskdAddress || "127.0.0.1:5030", "127.0.0.1:5030", (v, box) => {
    if (!/^[\w.-]+(:\d{1,5})?$|^https?:\/\/\S+$/.test(v)) { box.classList.add("bad"); return; }
    box.classList.remove("bad");
    setSetting("online.slskdAddress", v);
  }, { label: "Soulseek address", cls: "wide" })));
  on.appendChild(srow("Video search", "Stream or download from video sites", mkToggle(() => o.youtube !== false, (v) => setSetting("online.youtube", v))));
  on.appendChild(srow("Downloads folder", "Where downloads land", (() => {
    const w = el("span", "sctl");
    const t = el("span", "folder-path", esc(o.downloadsFolder || "Music\\Seamless Music Player\\Downloads"));
    t.title = o.downloadsFolder || "";
    const pick = el("button", "btn small", "Change");
    pick.addEventListener("click", async () => {
      const res = await IPC.call("library.addFolder", {});
      if (res && res.path) { setSetting("online.downloadsFolder", res.path); t.textContent = res.path; t.title = res.path; }
    });
    w.append(t, pick);
    return w;
  })()));

  /* about */
  const ab = sec("About", "");
  ab.appendChild(srow("Seamless Music Player", info ? `Version ${info.version}, using about ${info.memoryMb} MB of memory right now` : "", (() => {
    const w = el("span", "sctl");
    const rescan = el("button", "btn small", "Rescan library");
    rescan.addEventListener("click", async () => { await IPC.call("library.rescan", {}); toast("ok", "Rescan started", "New songs show up as they are found."); });
    const folders = el("button", "btn small", "Music folders");
    folders.addEventListener("click", () => nav("folders"));
    w.append(folders, rescan);
    return w;
  })()));
  root.appendChild(wrap);
}

/* ---------- playbar ---------- */
/* Rewrite a node only when its content really changed: the player state
   arrives four times a second, and unguarded writes rebuild icons and text
   nodes on every push, which reads as UI flicker (owner bug, 2026-11-25). */
function setIf(node, html) { if (node && node._h !== html) { node._h = html; node.innerHTML = html; } }
function txtIf(node, s) { if (node && node._t !== s) { node._t = s; node.textContent = s; } }

function updatePlaybar() {
  const p = S.player;
  const t = p.track;
  // State pushes arrive four times a second: only touch the DOM when a value
  // really changed, or the bar flickers (owner bug, 2026-11-25).
  txtIf($("#npTitle"), t ? t.title : "Nothing playing");
  txtIf($("#npArtist"), t ? (t.artists || []).join(", ") : "Pick a song and press play");
  $("#npTitle").classList.toggle("clickable", !!t);
  $("#npArtist").classList.toggle("clickable", !!t);
  $(".np").classList.toggle("idle", !t);
  const artBox = $("#npArt");
  // Same rule as the mini player: rebuild only when what it shows changes.
  const wantArt = t && t.artworkId ? String(t.artworkId) : "icon";
  if (artBox.dataset.id !== wantArt) {
    artBox.dataset.id = wantArt;
    if (wantArt === "icon") { artBox.dataset.want = wantArt; artBox.innerHTML = icon("songs"); }
    else {
      swapCover(artBox, wantArt, () => {
        const im = el("img");
        im.alt = ""; im.style.cssText = "width:100%;height:100%;object-fit:cover;border-radius:inherit";
        im.src = artSrc(t.artworkId);
        return im;
      });
    }
  }
  $("#loveBtn").classList.toggle("love-on", !!(t && t.love));
  setIf($("#rating"), t ? ratingStars(t.rating || 0, true) : "");
  setIf($("#playBtn"), icon(p.playing ? "pause" : "play"));
  $("#shuffleBtn").classList.toggle("on", !!p.shuffle);
  setIf($("#loopBtn"), icon(p.loop === "one" ? "repeat-one" : "repeat"));
  $("#loopBtn").classList.toggle("on", p.loop !== "off");
  setIf($("#volBtn"), icon(p.volume === 0 ? "mute" : "volume"));
  const volumePercent = Math.round((p.volume || 0) * 100);
  if (document.activeElement !== $("#volSlider")) $("#volSlider").value = volumePercent;
  if (document.activeElement !== $("#volValue")) $("#volValue").value = volumePercent + "%";
  $("#volSlider").setAttribute("aria-valuetext", volumePercent + "%");
  $("#volSlider").title = "Volume, " + volumePercent + "%";
  txtIf($("#posCur"), fmtTime(p.position));
  txtIf($("#posTotal"), fmtTime(p.duration));
  const sb = $("#sleepBtn");
  const st = p.sleepTimer;
  const badge = sb.querySelector(".sleep-badge") || (() => { const b = el("span", "sleep-badge"); sb.appendChild(b); return b; })();
  if (st && st.minutes != null && st.minutes > 0) { badge.textContent = st.minutes >= 60 ? Math.round(st.minutes / 60) + "h" : st.minutes + "m"; badge.style.display = ""; }
  else if (st && st.endOfSong) { badge.textContent = "1"; badge.style.display = ""; }
  else badge.style.display = "none";
  const sp = $("#speedBtn");
  setIf(sp, icon("speed"));
  sp.classList.toggle("on", (p.speed || 1) !== 1);
  updateWave();
  if (S.mini) updateMini();
}
let posAnchor = { pos: 0, at: 0 };
let posRaf = 0;
let lastShownSec = -1;
function livePosition() {
  const p = S.player;
  if (!p.playing || !p.duration) return p.position || 0;
  const dt = (performance.now() - posAnchor.at) / 1000;
  return Math.min(p.duration, Math.max(0, posAnchor.pos + dt * (p.speed || 1)));
}
function renderProgress(pos) {
  const dur = S.player.duration || 0;
  const ratio = dur > 0 ? Math.min(1, Math.max(0, pos / dur)) : 0;
  const fill = $("#waveFill");
  if (fill) fill.style.transform = `scaleX(${ratio})`;
  const thumb = $("#waveThumb");
  if (thumb) thumb.style.left = (ratio * 100) + "%";
  const mini = $("#miniFill");
  if (mini) mini.style.width = (ratio * 100) + "%";
  const sec = Math.floor(pos);
  if (sec !== lastShownSec) {
    lastShownSec = sec;
    $("#posCur").textContent = fmtTime(pos);
  }
}
function ensurePosLoop() {
  if (S.player.playing && S.player.duration > 0) {
    if (!posRaf) posRaf = requestAnimationFrame(posFrame);
  } else if (posRaf) {
    cancelAnimationFrame(posRaf);
    posRaf = 0;
  }
}
function posFrame() {
  posRaf = 0;
  if (!S.player.playing || !S.player.duration) return;
  const wave = $("#wave");
  if (!wave || !wave.classList.contains("dragging")) {
    const pos = livePosition();
    S.player.position = pos;
    renderProgress(pos);
    updateLyrics();
  }
  posRaf = requestAnimationFrame(posFrame);
}
function updateWave() {
  posAnchor = { pos: S.player.position || 0, at: performance.now() };
  lastShownSec = -1;
  renderProgress(posAnchor.pos);
  ensurePosLoop();
}
function waveSeek(e) {
  const wave = $("#wave");
  const r = wave.getBoundingClientRect();
  const ratio = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
  if (S.player.duration) {
    const sec = ratio * S.player.duration;
    S.player.position = sec;
    posAnchor = { pos: sec, at: performance.now() };
    lastShownSec = -1;
    renderProgress(sec);
    IPC.call("player.seek", { seconds: sec });
  }
  return ratio;
}
function initWave() {
  const wave = $("#wave");
  let dragging = false;
  wave.addEventListener("pointerdown", (e) => {
    dragging = true; wave.classList.add("dragging"); wave.setPointerCapture(e.pointerId);
    waveSeek(e);
  });
  wave.addEventListener("pointermove", (e) => {
    if (!dragging) return;
    const r = wave.getBoundingClientRect();
    const ratio = Math.min(1, Math.max(0, (e.clientX - r.left) / r.width));
    const sec = ratio * (S.player.duration || 0);
    lastShownSec = -1;
    renderProgress(sec);
  });
  wave.addEventListener("pointerup", (e) => { dragging = false; wave.classList.remove("dragging"); waveSeek(e); });
}

/* sleep timer menu */
function sleepMenu(x, y) {
  const cur = S.player.sleepTimer;
  const items = [
    { label: "Off", ic: "moon", check: !cur, fn: () => IPC.call("player.sleepTimer", { minutes: null }) },
    "sep",
    ...[15, 30, 45, 60, 90].map((m) => ({
      label: m + " minutes", ic: "clock", check: cur && cur.minutes === m,
      fn: () => IPC.call("player.sleepTimer", { minutes: m }),
    })),
    "sep",
    { label: "At the end of this song", ic: "songs", check: !!(cur && cur.endOfSong), fn: () => IPC.call("player.sleepTimer", { minutes: null, endOfSong: true }) },
  ];
  showMenu(items, x, y);
}
function speedMenu(x, y) {
  const cur = S.player.speed || 1;
  showMenu([0.75, 1, 1.25, 1.5, 2].map((r) => ({
    label: r === 1 ? "Normal speed" : r + "x", ic: "speed", check: cur === r,
    fn: () => IPC.call("player.speed", { rate: r }),
  })), x, y);
}

/* ---------- now playing page ---------- */
async function openNp() {
  S.np = true;
  const pg = $("#npPage");
  updateNpInfo();
  openPop(pg, "centre");
  loadLyrics();
  startViz();
}
function closeNp() {
  S.np = false;
  stopViz();
  closePop($("#npPage"), "centre");
}
function updateNpInfo() {
  const t = S.player.track;
  $("#npTitle2").textContent = t ? t.title : "Nothing playing";
  $("#npArtist2").textContent = t ? (t.artists || []).join(", ") : "";
  $("#npAlbum2").textContent = t ? t.album || "" : "";
  $("#npArtist2").classList.toggle("lnk", !!t);
  if (t && t.artworkId) {
    $("#npArtBig").src = artSrc(t.artworkId);
    $("#npBgArt").src = artSrc(t.artworkId);
  } else {
    $("#npArtBig").removeAttribute("src");
    $("#npBgArt").removeAttribute("src");
  }
  $("#npArtBig").style.display = t && t.artworkId ? "" : "none";
  if (t) $("#npAlbum2").innerHTML = `<span class="lnk">${esc(t.album || "")}</span>`;
}
async function loadLyrics() {
  const t = S.player.track;
  const box = $("#lyricsScroll");
  if (!t) { box.innerHTML = ""; $("#lyricsSource").textContent = ""; return; }
  box.innerHTML = `<div class="online-note">Looking for lyrics…</div>`;
  const res = await IPC.call("lyrics.get", { trackId: t.id });
  if (S.player.track !== t) return;
  S.lyrics = { trackId: t.id, data: res };
  box.innerHTML = "";
  if (!res || (!res.synced && !res.plain)) {
    box.appendChild(stateBox("info", "songs", "No lyrics for this song", "Nothing came back from the tags or the lyrics service."));
    $("#lyricsSource").textContent = "";
    return;
  }
  $("#lyricsSource").textContent = res.source ? "Lyrics: " + res.source : "";
  if (res.synced && res.synced.length) {
    S.lyrics.lines = res.synced.map((l) => ({ t: l.t, text: l.text, node: null }));
    res.synced.forEach((l, i) => {
      const d = el("div", "lyric-line upcoming");
      d.textContent = l.text;
      box.appendChild(d);
      S.lyrics.lines[i].node = d;
    });
  } else {
    const d = el("div", "lyrics-plain", esc(res.plain));
    box.appendChild(d);
  }
}
let lyricTimer = 0;
function updateLyrics() {
  if (!S.np || !S.lyrics || !S.lyrics.lines) return;
  const pos = S.player.position;
  let now = -1;
  S.lyrics.lines.forEach((l, i) => { if (l.t <= pos + 0.15) now = i; });
  if (now === S.lyrics.now) return;
  S.lyrics.now = now;
  S.lyrics.lines.forEach((l, i) => {
    l.node.classList.toggle("now", i === now);
    l.node.classList.toggle("past", i < now);
    l.node.classList.toggle("upcoming", i > now);
  });
  if (now >= 0) {
    const node = S.lyrics.lines[now].node;
    const box = $("#lyricsScroll");
    const top = node.offsetTop - box.clientHeight * 0.38;
    box.scrollTo({ top, behavior: "smooth" });
  }
}
function startLyricTimer() {
  stopLyricTimer();
  lyricTimer = setInterval(updateLyrics, 250);
}
function stopLyricTimer() { if (lyricTimer) { clearInterval(lyricTimer); lyricTimer = 0; } }

/* visualizer: one canvas, bars from viz events, only while visible */
let vizOn = false, vizBars = null, vizRaf = 0;
const vizCanvas = () => $("#vizCanvas");
function startViz() { vizOn = true; }
function stopViz() { vizOn = false; }
function drawViz() {
  if (!vizOn || !S.np) return;
  const c = vizCanvas();
  const dpr = window.devicePixelRatio || 1;
  const w = Math.max(60, Math.round(c.clientWidth * dpr)), h = Math.round(c.clientHeight * dpr);
  if (c.width !== w) c.width = w;
  if (c.height !== h) c.height = h;
  const ctx = c.getContext("2d");
  ctx.clearRect(0, 0, w, h);
  const bars = vizBars || [];
  if (!bars.length) return;
  const n = bars.length;
  const gap = 2 * dpr;
  const bw = (w - gap * (n - 1)) / n;
  const grad = ctx.createLinearGradient(0, 0, w, 0);
  grad.addColorStop(0, "#89B4FA");
  grad.addColorStop(1, "#CBA6F7");
  ctx.fillStyle = grad;
  for (let i = 0; i < n; i++) {
    const v = Math.max(0.03, Math.min(1, bars[i]));
    const bh = v * (h - 2);
    ctx.fillRect(i * (bw + gap), h - bh, bw, bh);
  }
}

/* ---------- mini player ---------- */
function toggleMini(force) {
  const want = force != null ? force : !S.mini;
  S.mini = want;
  const m = $("#miniPlayer");
  if (want) { updateMini(); openPop(m, "centre"); }
  else closePop(m, "centre");
  $("#miniBtn").classList.toggle("on", want);
}
function updateMini() {
  const t = S.player.track;
  txtIf($("#miniTitle"), t ? t.title : "Nothing playing");
  txtIf($("#miniArtist"), t ? (t.artists || []).join(", ") : "");
  const a = $("#miniArt");
  const src = t ? artSrc(t.artworkId) : "";
  if (a.dataset.src !== src) {
    a.dataset.src = src;
    swapCover(a, src || "icon", () => artImg(src, "mini-cover", "songs"));
  }
  setIf($("#miniPlay"), icon(S.player.playing ? "pause" : "play"));
  const pct = S.player.duration ? (S.player.position / S.player.duration) * 100 : 0;
  const w = pct.toFixed(3) + "%";
  const f = $("#miniFill");
  if (f._w !== w) { f._w = w; f.style.width = w; }
}

/* ---------- events and boot ---------- */
function onPlayerState(st) {
  if (!st) return;
  const trackChanged = !S.player.track || !st.track || S.player.track.id !== st.track.id;
  S.player = Object.assign({}, S.player, st, { speed: st.speed || S.player.speed || 1 });
  updatePlaybar();
  if (trackChanged) {
    S.lyrics = { trackId: null, data: null, lines: null, now: -1 };
    if (S.np) { updateNpInfo(); loadLyrics(); }
    markPlaying();
    if (S.queueOpen) renderQueue();
  }
  updateLyrics();
}
/* Move the playing highlight in place: no rebuild, so nothing flashes. */
function markPlaying() {
  const id = S.player.track && S.player.track.id;
  document.querySelectorAll("#page .row[data-id], #page .tbl-row[data-id]").forEach((r) => {
    r.classList.toggle("playing", id != null && String(id) === r.dataset.id);
  });
}
function wireEvents() {
  IPC.on("player.state", onPlayerState);
  // The clock and progress line move four times a second while a song plays.
  // Everything here writes only what really changed: the smooth rAF loop
  // paints the fills, so these pushes only keep the anchor honest.
  IPC.on("player.position", (p) => {
    if (!p) return;
    S.player.position = p.position || 0;
    if (p.duration && p.duration !== S.player.duration) {
      S.player.duration = p.duration;
      txtIf($("#posTotal"), fmtTime(S.player.duration));
    }
    if (!$("#wave").classList.contains("dragging")) {
      posAnchor = { pos: S.player.position || 0, at: performance.now() };
      renderProgress(S.player.position || 0);
      ensurePosLoop();
    }
    updateLyrics();
  });
  IPC.on("popup.picked", (p) => {
    if (!p) return;
    const w = popupWaiters.get(p.token);
    popupWaiters.delete(p.token);
    if (p.token === popupTokenNow) popupTokenNow = null;
    if (w && w.onPick) { try { w.onPick(p.id, p.values || {}); } catch (err) { console.error(err); } }
  });
  IPC.on("popup.closed", (p) => {
    if (!p) return;
    const w = popupWaiters.get(p.token);
    popupWaiters.delete(p.token);
    if (p.token === popupTokenNow) popupTokenNow = null;
    if (w && w.onClose) { try { w.onClose(); } catch (err) { console.error(err); } }
  });
  IPC.on("viz", (p) => { vizBars = p && p.bars ? p.bars : null; if (S.np) requestAnimationFrame(drawViz); });
  /* Changes arrive in bursts while a folder copies in: wait for a quiet
     moment, then refresh once. The songs list updates its rows in place;
     other pages rebuild off screen and keep their scroll. Settings is left
     alone while the owner may be typing in it. */
  let libT = 0;
  IPC.on("library.changed", () => {
    clearTimeout(libT);
    libT = setTimeout(async () => {
      S.overview = await IPC.call("library.overview");
      S.likes = null;
      if (S.page === "songs" && S.songsRefresh) S.songsRefresh();
      else if (S.page !== "settings") renderPage();
    }, 400);
  });
  IPC.on("scan.progress", (p) => {
    const done = p.done >= p.total;
    S.scan = done ? null : p;
    const hint = document.querySelector("#page .songs-tools .hint");
    if (hint) txtIf(hint, done ? "" : `Scanning: ${p.done} of ${p.total}`);
  });
  IPC.on("online.results", (p) => {
    if (!p || p.query !== S.online.q) return;
    S.online.soulseek = p.soulseek || [];
    S.online.albums = p.albums || [];
    S.online.youtube = p.youtube || [];
    S.online.peersProblem = p.peersProblem || "";
    S.online.busy = !!(p.searchingPeers || p.searchingYouTube);
    S.online.failed = false;
    setOnlineSpin();
    renderOnline();
  });
  IPC.on("track.updated", (t) => {
    if (!t || t.id == null) return;
    if (S.player.track && S.player.track.id === t.id) {
      S.player.track = Object.assign({}, S.player.track, t);
      $("#loveBtn").classList.toggle("love-on", !!S.player.track.love);
      $("#rating").innerHTML = ratingStars(S.player.track.rating || 0, true);
    }
    if (S.songs && S.songs.cache) {
      for (const [k, item] of S.songs.cache) {
        if (item && item.id === t.id) S.songs.cache.set(k, Object.assign({}, item, t));
      }
      if (S.songsRender) S.songsRender();
    }
    // The Likes page follows the heart.
    if (S.page === "likes") { clearTimeout(S.likesT); S.likesT = setTimeout(() => renderPage(), 150); }
    else S.likes = null;
  });
  IPC.on("download.progress", (p) => {
    if (!p) return;
    for (const [rid, d] of S.downloads) {
      if (d.jobId === p.jobId || (!d.jobId && rid === p.jobId)) {
        if (d.state === "done") break;
        d.jobId = p.jobId;
        d.pct = p.pct;
        d.label = p.label || "";
        d.state = p.state;
        if (p.state === "done") toast("ok", "Added to your songs", "It is in Songs now, ready to like and rate.");
        else if (p.state === "error") { toast("error", "Download failed", p.label || "The source stopped answering."); S.downloads.delete(rid); }
        break;
      }
    }
    renderOnline();
  });
  IPC.on("toast", (p) => { if (p) toast(p.kind || "ok", "", p.text || ""); });
}
function wireControls() {
  $("#playBtn").addEventListener("click", () => IPC.call("player.toggle", {}));
  $("#nextBtn").addEventListener("click", () => IPC.call("player.next", {}));
  $("#prevBtn").addEventListener("click", () => IPC.call("player.prev", {}));
  $("#shuffleBtn").addEventListener("click", () => IPC.call("player.shuffle", { on: !S.player.shuffle }));
  $("#loopBtn").addEventListener("click", () => {
    const mode = S.player.loop === "off" ? "all" : S.player.loop === "all" ? "one" : "off";
    IPC.call("player.loop", { mode });
  });
  $("#loveBtn").addEventListener("click", () => {
    const t = S.player.track;
    if (!t) return;
    const next = !t.love;
    t.love = next;
    $("#loveBtn").classList.toggle("love-on", next);
    setLove([t.id], next);
  });
  $("#rating").addEventListener("click", (e) => {
    const t = S.player.track;
    const star = e.target.closest(".star");
    if (!t || !star) return;
    const stars = [...$("#rating").querySelectorAll(".star")];
    const clicked = stars.indexOf(star) + 1;
    const next = (t.rating || 0) === clicked ? 0 : clicked;
    t.rating = next;
    $("#rating").innerHTML = ratingStars(next, true);
    setRating([t.id], next);
  });
  // Volume runs 0 to 100%. The slider moves in 1% steps; the wheel and arrow
  // keys move to the next 5% mark; the box takes any whole number typed in.
  const setVolume = (percent) => {
    const v = Math.max(0, Math.min(100, Math.round(Number(percent) || 0)));
    if (v > 0) S.lastVol = v / 100;
    S.player.volume = v / 100;
    const sl = $("#volSlider");
    sl.value = v;
    sl.setAttribute("aria-valuetext", v + "%");
    sl.title = "Volume, " + v + "%";
    if (document.activeElement !== $("#volValue")) $("#volValue").value = v + "%";
    $("#volBtn").innerHTML = icon(v === 0 ? "mute" : "volume");
    IPC.call("player.volume", { value: v / 100 });
    return v;
  };
  const volNow = () => Math.round((S.player.volume || 0) * 100);
  const volStep = (up) => setVolume(up ? Math.floor(volNow() / 5) * 5 + 5 : Math.ceil(volNow() / 5) * 5 - 5);
  $("#volSlider").addEventListener("input", (e) => setVolume(e.target.value));
  $("#volSlider").addEventListener("keydown", (e) => {
    const up = e.key === "ArrowUp" || e.key === "ArrowRight" || e.key === "PageUp";
    const down = e.key === "ArrowDown" || e.key === "ArrowLeft" || e.key === "PageDown";
    if (up || down) { e.preventDefault(); volStep(up); }
  });
  const volBox = $("#volValue");
  const volWheel = (e) => { e.preventDefault(); if (e.deltaY) volStep(e.deltaY < 0); if (document.activeElement === volBox) volBox.value = String(volNow()); };
  $("#volSlider").addEventListener("wheel", volWheel, { passive: false });
  volBox.addEventListener("wheel", volWheel, { passive: false });
  volBox.addEventListener("focus", () => { volBox.value = String(volNow()); volBox.select(); });
  volBox.addEventListener("input", () => { const d = volBox.value.replace(/[^0-9]/g, "").slice(0, 3); if (d !== volBox.value) volBox.value = d; });
  volBox.addEventListener("keydown", (e) => {
    if (e.key === "Enter") { e.preventDefault(); volBox.blur(); }
    else if (e.key === "Escape") { e.preventDefault(); e.stopPropagation(); volBox._cancel = true; volBox.blur(); }
    else if (e.key === "ArrowUp" || e.key === "ArrowDown") { e.preventDefault(); volStep(e.key === "ArrowUp"); volBox.value = String(volNow()); volBox.select(); }
  });
  volBox.addEventListener("blur", () => {
    const typed = volBox.value.trim();
    if (!volBox._cancel && typed !== "" && !isNaN(Number(typed))) setVolume(typed);
    volBox._cancel = false;
    volBox.value = volNow() + "%";
  });
  $("#volBtn").addEventListener("click", () => {
    if (S.player.volume === 0) setVolume(Math.round((S.lastVol == null ? 0.64 : S.lastVol) * 100));
    else setVolume(0);
  });
  $("#sleepBtn").addEventListener("click", (e) => { const r = e.currentTarget.getBoundingClientRect(); sleepMenu(r.left, r.top - 8); });
  $("#speedBtn").addEventListener("click", (e) => { const r = e.currentTarget.getBoundingClientRect(); speedMenu(r.left, r.top - 8); });
  $("#queueBtn").addEventListener("click", () => toggleQueue());
  $("#miniBtn").addEventListener("click", () => toggleMini(true));
  $("#npArt").addEventListener("click", () => { if (S.player.track) openNp(); });
  $("#npTitle").addEventListener("click", () => { const t = S.player.track; if (t) nav("artist", { name: (t.artists || [])[0] }); });
  $("#npArtist").addEventListener("click", () => { const t = S.player.track; if (t) nav("artist", { name: (t.artists || [])[0] }); });
  initWave();

  $("#npBack").addEventListener("click", closeNp);
  $("#npQueue").addEventListener("click", () => toggleQueue());
  $("#npAlbum2").addEventListener("click", (e) => {
    const t = S.player.track;
    if (e.target.classList.contains("lnk") && t) nav("album", { albumKey: t.albumKey });
  });
  $("#npArtist2").addEventListener("click", () => { const t = S.player.track; if (t && (t.artists || []).length) nav("artist", { name: t.artists[0] }); });

  const inp = $("#searchInput");
  inp.addEventListener("input", onSearchInput);
  inp.addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); openSearchPage(); } });
  $("#searchClear").addEventListener("click", clearSearch);
  $("#onlineClose").addEventListener("click", () => { clearSearchResults(); closeOnline(); });
  $("#queueClose").addEventListener("click", () => toggleQueue(false));

  $("#miniPrev").addEventListener("click", () => IPC.call("player.prev", {}));
  $("#miniPlay").addEventListener("click", () => IPC.call("player.toggle", {}));
  $("#miniNext").addEventListener("click", () => IPC.call("player.next", {}));
  $("#miniExpand").addEventListener("click", () => { toggleMini(false); if (S.player.track) openNp(); });
  $("#miniMin").addEventListener("click", () => IPC.call("window.minimize", {}));
  // The app's own title bar (Settings, Title bar): drag, buttons and edge grips.
  $("#appbarDrag").addEventListener("mousedown", (e) => { if (e.button === 0 && e.detail < 2) IPC.call("window.startDrag", {}); });
  $("#appbarDrag").addEventListener("dblclick", () => IPC.call("window.maximize", {}));
  $("#winMin").addEventListener("click", () => IPC.call("window.minimize", {}));
  $("#winMax").addEventListener("click", () => IPC.call("window.maximize", {}));
  $("#winClose").addEventListener("click", () => IPC.call("window.close", {}));
  document.querySelectorAll(".grip").forEach((g) => g.addEventListener("mousedown", (e) => {
    if (e.button === 0) { e.preventDefault(); IPC.call("window.startResize", { dir: g.dataset.dir }); }
  }));
  $("#miniClose").addEventListener("click", () => { toggleMini(false); IPC.call("window.close", {}); });

  document.addEventListener("keydown", (e) => {
    // The pop-up window never takes focus, so it plays every key we forward.
    if (popupTokenNow != null && !e.ctrlKey) {
      e.preventDefault();
      IPC.call("popup.key", { key: e.key });
      return;
    }
    if (e.ctrlKey && !e.altKey && (e.key === "=" || e.key === "+" || e.code === "NumpadAdd")) { e.preventDefault(); setZoom(zoomNow() + 0.1); }
    else if (e.ctrlKey && !e.altKey && (e.key === "-" || e.key === "_" || e.code === "NumpadSubtract")) { e.preventDefault(); setZoom(zoomNow() - 0.1); }
    else if (e.ctrlKey && !e.altKey && (e.key === "0" || e.code === "Numpad0")) { e.preventDefault(); setZoom(1); }
    else if (e.ctrlKey && e.key.toLowerCase() === "f") { e.preventDefault(); $("#searchInput").focus(); }
    else if (e.key === "Escape") {
      if (S.mini) toggleMini(false);
      else if (S.np) closeNp();
      else if (S.queueOpen) toggleQueue(false);
      else if (S.online.open) { clearSearchResults(); closeOnline(); }
      else popupClose();
    }
  });
  document.addEventListener("keydown", kbdKey);
  document.addEventListener("mousedown", (e) => {
    if (popupTokenNow != null) popupClose();
    if (S.online.open && !e.target.closest("#onlinePanel") && !e.target.closest("#searchBox")) { S.online.open = false; closePop($("#onlinePanel"), "right"); const u = document.querySelector(".online-underlay"); if (u) closePop(u, "right", true); }
    if (S.queueOpen && !e.target.closest("#queueDrawer") && !e.target.closest("#queueBtn")) toggleQueue(false);
  }, true);

  setInterval(() => { if (S.np && S.player.playing) drawViz(); }, 100);
  setInterval(updateLyrics, 500);
}
/* ---------- pop-up window page (?popup=1): draws only the pop-up surface.
   The native window is the acrylic glass: transparent body, no blur, no fill.
   Contract in SPEC.md: render(payload) -> popup.size, shown() -> open animation,
   hide() -> close animation -> popup.hidden, click -> popup.pick, Esc -> popup.close. */
const CHECK_HTML = `<span class="ic chk"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${ICONS.check}</svg></span>`;

/* ---------- toast window page (?toast=1&slot=N) ----------
   Each toast has its own glass window, so nothing between two stacked toasts
   is glass. add(args) -> measure -> toast.size -> the window shows -> shown()
   -> fade in. After 3.4 s it fades out, and toast.hidden hides the window.
   A new add replaces the toast in place. clear() drops it at once (the main
   window moved). Every message carries the slot and the toast's gen, so Rust
   ignores a replaced toast's late messages. Rust stacks the windows. */
function bootToast() {
  document.body.classList.add("popup", "toastpage");
  /* Until the first toast brings the desktop's live radius, Windows' own 8. */
  document.documentElement.style.setProperty("--pop-r", "8px");
  ["#app", "#npPage", "#onlinePanel", "#queueDrawer", "#miniPlayer", "#popupLayer"].forEach((sel) => {
    const n = document.querySelector(sel);
    if (n) n.remove();
  });
  hydrateIcons(document);
  const box = $("#toasts");
  const slot = Number(new URLSearchParams(location.search).get("slot")) || 0;
  const T = { shown: false, gen: 0, timers: new Set() };
  const post = (cmd, args) => IPC.post({ id: 0, cmd, args: Object.assign({ slot, gen: T.gen }, args || {}) });
  function setMotion(m) {
    const r = document.documentElement;
    r.dataset.motion = m && m.on === false ? "off" : "on";
    r.dataset.speed = m && m.speed && m.speed !== "normal" ? m.speed : "";
  }
  function sendSize() {
    const t = box.querySelector(".toast");
    if (!t) return;
    const r = t.getBoundingClientRect();
    post("toast.size", { w: Math.ceil(r.width), h: Math.ceil(r.height), fade: readDur(t, "--dur-open") });
    /* The window rounds the size up: the toast then fills it to the last
       pixel, so no strip of bare glass shows past its edge. */
    t.classList.add("fit");
  }
  function later(fn, ms) {
    const t = setTimeout(() => { T.timers.delete(t); fn(); }, ms);
    T.timers.add(t);
  }
  function stop() {
    T.timers.forEach(clearTimeout); T.timers.clear();
    box.innerHTML = "";
  }
  function drop(t) {
    if (!t.isConnected) return;
    t.remove();
    T.shown = false;
    post("toast.hidden");
  }
  function close(t) {
    if (!t.isConnected || t.classList.contains("closing")) return;
    const dur = readDur(t, "--dur-close");
    if (!dur) { drop(t); return; }
    t.classList.remove("anim-in-top");
    t.classList.add("closing", "anim-out-top");
    /* The window fades with it, so no empty glass lingers. */
    post("toast.fade", { ms: dur });
    later(() => drop(t), dur + 20);
  }
  function reveal(t) {
    t.classList.remove("pre");
    if (readDur(t, "--dur-open") > 0) { void t.offsetWidth; t.classList.add("anim-in-top"); }
  }
  function add(a) {
    a = a || {};
    stop();
    T.gen = Number(a.gen) || T.gen + 1;
    setMotion(a.motion);
    // The window rounds at the desktop's corner radius: the ring follows it.
    if (Number(a.radius) > 0) document.documentElement.style.setProperty("--pop-r", Number(a.radius).toFixed(2) + "px");
    const t = toastNode(a.kind, a.title, a.text, a.art, a.ic);
    t.classList.add("pre");
    box.appendChild(t);
    requestAnimationFrame(sendSize);
    if (T.shown) reveal(t);
    later(() => close(t), 3400);
  }
  function shown() {
    T.shown = true;
    box.querySelectorAll(".toast.pre").forEach(reveal);
  }
  function clear() {
    const had = !!box.children.length || T.shown;
    stop();
    T.shown = false;
    if (had) post("toast.hidden");
  }
  window.__smpToast = { add, shown, clear };
}

function bootPopup() {
  document.body.classList.add("popup");
  /* the pop-up window draws nothing but the surface: drop the main page DOM */
  ["#app", "#npPage", "#onlinePanel", "#queueDrawer", "#miniPlayer", "#toasts"].forEach((sel) => {
    const n = document.querySelector(sel);
    if (n) n.remove();
  });
  hydrateIcons(document);
  const layer = $("#popupLayer");
  const P = {
    token: "", kind: "menu", place: "point", surface: null, shown: false,
    rows: [], kbd: -1, buf: "", bufT: 0, fallback: 0, items: [], stack: [],
  };

  IPC.call("settings.get").then((st) => {
    if (st) { S.settings = st; applySettings(); }
  }).catch(() => {});

  function motionOn() {
    const r = document.documentElement;
    const key = P.kind === "dialog" ? "dialogs" : "menus";
    return r.dataset.motion !== "off" && !(r.dataset.still || "").split(" ").includes(key);
  }
  function readDur(varName) {
    const raw = getComputedStyle(document.documentElement).getPropertyValue(varName) || "120ms";
    const n = parseInt(raw, 10);
    return isFinite(n) && n >= 0 ? n : 120;
  }
  function post(cmd, args) { IPC.post({ id: 0, cmd, args: args || {} }); }
  function sendSize() {
    if (!P.surface) return;
    /* one surface fills the whole window; sub-menus drill down inside it */
    const r = P.surface.getBoundingClientRect();
    post("popup.size", { token: P.token, w: Math.ceil(r.width), h: Math.ceil(r.height) });
  }
  /* which way the surface slides, away from the edge it is anchored to */
  function slideDir() {
    if (P.kind === "dialog" || P.kind === "popover") return "up";
    if (P.place === "above" || P.place === "top") return "up";
    if (P.place === "end" || P.place === "right") return "side";
    return "down";
  }

  function makeRow(it) {
    if (!it || it.sep) return el("div", "menu-sep");
    const b = el("button", "menu-item" + (it.danger ? " danger" : "") + (it.disabled ? " disabled" : ""));
    b.type = "button";
    b.tabIndex = -1;
    b.dataset.id = it.id || "";
    let html = `${icon(it.icon || "info")}<span>${esc(it.label || "")}</span>`;
    if (it.hint) html += `<span class="hint">${esc(it.hint)}</span>`;
    if (it.children) html += `<span class="sub-arrow">${icon("chevron-right")}</span>`;
    else if (it.checked) html += CHECK_HTML;
    b.innerHTML = html;
    if (it.children) b._kids = it.children;
    return b;
  }

  /* fill a menu surface with one level of rows; a "Back" row leads a sub-level */
  function fillMenu(s, items, backLabel) {
    s.innerHTML = "";
    if (backLabel) {
      const b = makeRow({ id: "__back", icon: "chevron-left", label: backLabel });
      b.classList.add("menu-back");
      s.appendChild(b);
      s.appendChild(el("div", "menu-sep"));
    }
    items.forEach((it) => s.appendChild(makeRow(it)));
    P.items = items;
    P.rows = [...s.querySelectorAll(".menu-item:not(.disabled)")];
    P.kbd = -1;
  }
  function buildMenuSurface(payload, list) {
    const s = el("div", "menu pop-surface" + (list ? " plist" : ""));
    fillMenu(s, payload.items || [], "");
    return s;
  }
  function buildPopover(payload) {
    const s = el("div", "pop-surface ppop");
    if (payload.title) s.appendChild(el("div", "ppop-title", esc(payload.title)));
    if (payload.body) s.appendChild(el("div", "ppop-body", payload.body));
    return s;
  }
  function buildDialog(payload) {
    const s = el("div", "dialog pdlg pop-surface");
    const head = el("div", "dlg-head");
    head.innerHTML = `<h3>${esc(payload.title || "")}</h3>`;
    s.appendChild(head);
    s.appendChild(el("div", "dlg-body", payload.body || ""));
    const act = el("div", "dlg-actions");
    (payload.items || []).forEach((a) => {
      const b = el("button", "btn" + (a.primary ? " primary" : ""));
      b.type = "button";
      b.textContent = a.label || "";
      b.dataset.id = a.id || "";
      act.appendChild(b);
    });
    s.appendChild(act);
    return s;
  }

  function collectValues() {
    const vals = {};
    if (!P.surface) return vals;
    P.surface.querySelectorAll("[data-name]").forEach((n) => {
      vals[n.dataset.name] = n.type === "checkbox" ? n.checked : n.value;
    });
    P.surface.querySelectorAll("[data-check-group]").forEach((g) => {
      vals[g.dataset.checkGroup] = [...g.querySelectorAll(".col-opt.on")].map((o) => o.dataset.check);
    });
    return vals;
  }
  function pick(id) {
    const missing = [...P.surface.querySelectorAll("[data-name][required]")].some((n) => !String(n.value).trim());
    if (missing) {
      const bad = [...P.surface.querySelectorAll("[data-name][required]")].find((n) => !String(n.value).trim());
      bad.classList.add("need-name");
      try { bad.focus(); } catch (e) {}
      setTimeout(() => bad.classList.remove("need-name"), 900);
      return;
    }
    post("popup.pick", { token: P.token, id, values: collectValues() });
  }

  function render(payload) {
    payload = payload || {};
    if (payload.motion) {
      const r = document.documentElement, m = payload.motion;
      r.dataset.motion = m.on === false ? "off" : "on";
      r.dataset.speed = m.speed && m.speed !== "normal" ? m.speed : "";
      r.dataset.still = m.still || "";
    }
    /* The native window rounds at the live corner radius (Rust sends it in CSS
       px). The surface and its ring follow it, or the corner cuts the ring. */
    const rad = Number(payload.radius) > 0 ? Number(payload.radius) : 8 / (window.devicePixelRatio || 1);
    document.documentElement.style.setProperty("--pop-r", rad.toFixed(2) + "px");
    P.token = payload.token || "";
    P.kind = payload.kind || "menu";
    P.place = payload.placement || "point";
    P.shown = false;
    P.rows = []; P.kbd = -1; P.buf = ""; P.stack = []; P.items = [];
    clearTimeout(P.hideT); // a replaced pop-up's close timer must not wipe this one
    layer.innerHTML = "";
    let s;
    if (P.kind === "dialog") s = buildDialog(payload);
    else if (P.kind === "popover") s = buildPopover(payload);
    else s = buildMenuSurface(payload, P.kind === "list");
    s.classList.add("pre");
    layer.appendChild(s);
    P.surface = s;
    if (P.kind !== "menu" && P.kind !== "list") P.rows = [];
    requestAnimationFrame(() => {
      sendSize();
      if (P.kind === "dialog") {
        const f = s.querySelector("input, textarea");
        if (f) setTimeout(() => { try { f.focus(); } catch (e) {} }, 0);
      }
    });
    clearTimeout(P.fallback);
    P.fallback = setTimeout(() => { if (!P.shown) shown(); }, 500);
  }

  function shown() {
    if (!P.surface || P.shown) return;
    P.shown = true;
    clearTimeout(P.fallback);
    const s = P.surface;
    s.classList.remove("pre");
    if (motionOn()) s.classList.add("anim-in-" + slideDir());
    /* The window stays fully clear until this frame has painted: tell Rust,
       two frames on, so the glass and the whole ring appear together. */
    const tok = P.token;
    requestAnimationFrame(() => requestAnimationFrame(() => post("popup.painted", { token: tok })));
  }

  /* Rust force-hid the window (close timer stalled): drop everything now. */
  function reset() {
    clearTimeout(P.fallback); clearTimeout(P.hideT);
    layer.innerHTML = "";
    P.surface = null; P.shown = false; P.rows = []; P.kbd = -1; P.stack = []; P.items = [];
  }

  function hide() {
    clearTimeout(P.fallback);
    const tok = P.token;
    if (!P.surface) { post("popup.hidden", { token: tok }); return; }
    const s = P.surface;
    const finish = () => {
      // A newer render may have replaced this surface: only clean up our own.
      if (P.surface !== s) return;
      layer.innerHTML = ""; P.surface = null; P.stack = [];
      post("popup.hidden", { token: tok });
    };
    if (!motionOn()) { finish(); return; }
    const dir = slideDir();
    s.classList.remove("anim-in-down", "anim-in-up", "anim-in-side");
    s.classList.add("closing", "anim-out-" + dir);
    clearTimeout(P.hideT);
    P.hideT = setTimeout(finish, readDur("--dur-close") + 20);
  }

  /* sub-menus drill down: the same surface swaps to the child rows with a
     Back row on top. No second panel, so there is one glass, one ring. */
  function openSubmenu(row, viaKey) {
    if (!row || !row._kids || !P.surface) return;
    const label = (row.querySelector("span") || row).textContent.trim();
    P.stack.push({ items: P.items, label: P.stack.length ? P.surface.querySelector(".menu-back span")?.textContent || "" : "" });
    fillMenu(P.surface, row._kids, label || "Back");
    if (viaKey) setKbd(1); // first real row (0 is Back)
    requestAnimationFrame(sendSize);
  }
  function goBack(viaKey) {
    if (!P.stack.length || !P.surface) return false;
    const prev = P.stack.pop();
    fillMenu(P.surface, prev.items, P.stack.length ? prev.label || "Back" : "");
    if (viaKey) setKbd(0);
    requestAnimationFrame(sendSize);
    return true;
  }

  function setKbd(i) {
    if (!P.rows.length) return;
    P.kbd = (i + P.rows.length) % P.rows.length;
    P.rows.forEach((r) => r.classList.remove("kbd"));
    P.rows[P.kbd].classList.add("kbd");
    P.rows[P.kbd].scrollIntoView({ block: "nearest" });
  }
  function activate(row) {
    if (!row || row.classList.contains("disabled")) return;
    if (row.dataset.id === "__back") { goBack(true); return; }
    if (row._kids) { openSubmenu(row, true); return; }
    pick(row.dataset.id);
  }
  function typeFind(ch) {
    const now = Date.now();
    P.buf = now - P.bufT > 700 ? ch : P.buf + ch;
    P.bufT = now;
    const buf = P.buf.toLowerCase();
    const start = P.kbd + 1;
    for (let k = 0; k < P.rows.length; k++) {
      const i = (start + k) % P.rows.length;
      const label = (P.rows[i].textContent || "").trim().toLowerCase();
      if (label.startsWith(buf) || (P.buf.length > 1 && label.includes(buf))) { setKbd(i); return; }
    }
  }

  layer.addEventListener("mousedown", (e) => {
    if (P.kind !== "dialog") return;
    const head = e.target.closest(".dlg-head");
    if (head && !e.target.closest("input, textarea, select, button")) post("window.startDrag");
  });
  layer.addEventListener("click", (e) => {
    const row = e.target.closest(".menu-item");
    if (row) {
      if (row.dataset.id === "__back") goBack(false);
      else if (row._kids) openSubmenu(row, false);
      else activate(row);
      return;
    }
    const opt = e.target.closest(".col-opt");
    if (opt) {
      opt.classList.toggle("on");
      const box = opt.querySelector(".box");
      if (box) box.innerHTML = opt.classList.contains("on") ? CHECK_HTML : "";
      return;
    }
    const btn = e.target.closest(".dlg-actions .btn");
    if (btn) pick(btn.dataset.id);
  });

  function handleKey(e) {
    if (!P.surface) return;
    if (e.key === "Escape") {
      e.preventDefault();
      if (!goBack(true)) post("popup.close", { token: P.token });
      return;
    }
    if (P.kind === "dialog" || P.kind === "popover") {
      if (e.key === "Enter" && e.target.tagName !== "BUTTON") {
        const p = P.surface.querySelector(".dlg-actions .btn.primary");
        if (p) { e.preventDefault(); p.click(); }
      }
      return;
    }
    if (e.key === "ArrowDown") { e.preventDefault(); setKbd(P.kbd + 1); }
    else if (e.key === "ArrowUp") { e.preventDefault(); setKbd(P.kbd - 1); }
    else if (e.key === "Enter") { e.preventDefault(); activate(P.rows[P.kbd]); }
    else if (e.key === "ArrowRight") { e.preventDefault(); const r = P.rows[P.kbd]; if (r && r._kids) openSubmenu(r, true); }
    else if (e.key === "ArrowLeft" || e.key === "Backspace") { e.preventDefault(); goBack(true); }
    else if (e.key.length === 1 && !e.ctrlKey && !e.altKey && !e.metaKey) typeFind(e.key);
  }
  document.addEventListener("keydown", handleKey);

  window.__smpPopup = {
    render, shown, hide, reset,
    key(p) {
      handleKey({ key: p.key, ctrlKey: false, altKey: false, metaKey: false, target: { tagName: "" }, preventDefault() {} });
    },
  };
}

async function boot() {
  hydrateIcons(document);
  S.settings = (await IPC.call("settings.get")) || {};
  applySettings();
  loadSongsSort();
  buildTabs();
  wireEvents();
  wireControls();
  S.overview = await IPC.call("library.overview");
  const st = await IPC.call("player.state", {});
  if (st) onPlayerState(Object.assign({ track: null, playing: false, position: 0, duration: 0, volume: 0.64, shuffle: false, loop: "off", sleepTimer: null }, st));
  else updatePlaybar();
  markTabs();
  renderPage();
}
/* ---------- tooltips ----------
   WebView2 draws title attributes as the stock Windows tooltip (grey, square,
   1px edge). Every title, now and later, moves into data-tip and one styled
   tip draws it instead, in the main window and in every pop-up window. */
(function tooltips() {
  const SHOW_MS = 450, GAP = 8, PAD = 6;
  let tip = null, target = null, timer = 0, outTimer = 0, shown = false;
  function adopt(el) {
    const t = el.getAttribute("title");
    if (t) el.dataset.tip = t; else delete el.dataset.tip;
    el.removeAttribute("title");
    if (el === target && shown) { if (t) fill(el); else hide(true); }
  }
  function sweep(node) {
    if (node.nodeType !== 1) return;
    if (node.hasAttribute("title")) adopt(node);
    node.querySelectorAll("[title]").forEach(adopt);
  }
  new MutationObserver((list) => {
    for (const m of list) {
      if (m.type === "attributes") { if (m.target.hasAttribute("title")) adopt(m.target); }
      else m.addedNodes.forEach(sweep);
    }
  }).observe(document.documentElement, { subtree: true, childList: true, attributes: true, attributeFilter: ["title"] });
  sweep(document.body || document.documentElement);

  function still() {
    const r = document.documentElement;
    return r.dataset.motion === "off" || (r.dataset.still || "").split(" ").includes("tooltips");
  }
  function closeMs() {
    const n = parseInt(getComputedStyle(document.documentElement).getPropertyValue("--dur-close"), 10);
    return Number.isFinite(n) ? n : 120;
  }
  function box() {
    if (!tip) {
      tip = document.createElement("div");
      tip.className = "tip"; tip.hidden = true;
      tip.setAttribute("role", "tooltip");
      document.body.appendChild(tip);
    }
    return tip;
  }
  function fill(el) {
    const t = box();
    t.textContent = el.dataset.tip;
    t.style.left = "0px"; t.style.top = "0px";
    const r = el.getBoundingClientRect(), w = t.offsetWidth, h = t.offsetHeight;
    const vw = document.documentElement.clientWidth, vh = document.documentElement.clientHeight;
    let top = r.bottom + GAP, side = "below";
    if (top + h > vh - PAD) { top = r.top - GAP - h; side = "above"; }
    top = Math.max(PAD, Math.min(vh - h - PAD, top));
    const left = Math.max(PAD, Math.min(vw - w - PAD, r.left + r.width / 2 - w / 2));
    t.style.left = Math.round(left) + "px"; t.style.top = Math.round(top) + "px";
    t.dataset.side = side;
  }
  function show(el) {
    if (!el.isConnected || !el.dataset.tip) return;
    const t = box();
    clearTimeout(outTimer);
    t.classList.remove("closing", "show");
    t.hidden = false;
    fill(el);
    void t.offsetWidth;
    t.classList.add("show");
    shown = true;
  }
  function hide(now) {
    clearTimeout(timer); timer = 0;
    target = null;
    if (!tip || tip.hidden) { shown = false; return; }
    shown = false;
    clearTimeout(outTimer);
    tip.classList.remove("show");
    if (now || still()) { tip.hidden = true; return; }
    tip.classList.add("closing");
    outTimer = setTimeout(() => { tip.hidden = true; tip.classList.remove("closing"); }, closeMs());
  }
  document.addEventListener("pointerover", (e) => {
    const el = e.target.closest && e.target.closest("[data-tip]");
    if (el === target) return;
    const moving = shown;
    hide(true);
    if (!el || !el.dataset.tip) return;
    target = el;
    timer = setTimeout(() => { timer = 0; if (target === el) show(el); }, moving ? 0 : SHOW_MS);
  }, true);
  document.addEventListener("pointerout", (e) => {
    if (target && !(e.relatedTarget && target.contains(e.relatedTarget))) hide(false);
  }, true);
  ["pointerdown", "wheel", "keydown"].forEach((k) => document.addEventListener(k, () => hide(true), true));
  document.addEventListener("scroll", () => hide(true), true);
  window.addEventListener("blur", () => hide(true));
})();

if (POPUP_MODE || TOAST_MODE) {
  const b = POPUP_MODE ? bootPopup : bootToast;
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", b);
  else b();
} else {
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", boot);
  else boot();
}
