/* Headless UI check for Seamless Music Player.
   Run with:  node tests/ui/run.cjs            (offline; fails on any FAIL or page error)
   or, from the project folder:
              playwright-cli open
              playwright-cli --raw run-code --filename=tests/ui/ui_check.js
              playwright-cli close
   Loads ui/ with a stub window.ipc answering the SPEC.md contract with fake
   data, screenshots the main pages and a pop-up menu, and reports IPC checks
   and console errors as JSON. Headless only, never a visible window. The
   page and the reports folder come from the project folder it runs in, or
   from globalThis.SMP_UI_CHECK = { url, reports } when a runner sets it. */
async page => {
  const CFG = globalThis.SMP_UI_CHECK || {};
  const HERE = String(typeof process !== "undefined" && process.cwd ? process.cwd() : ".").replace(/\\/g, "/").replace(/\/$/, "");
  const REPORTS = CFG.reports || HERE + "/reports/";
  const URL = CFG.url || "file://" + (HERE.startsWith("/") ? "" : "/") + encodeURI(HERE) + "/ui/index.html";
  const errors = [];
  const results = {};
  // A failing check keeps its detail beside it (a diagnostic, not a check).
  const check = (name, ok, detail) => {
    results[name] = ok ? "ok" : "FAIL";
    if (!ok && detail !== undefined) results[name + " detail"] = String(detail).slice(0, 600);
  };
  const watch = (pg, label) => {
    pg.on("console", (m) => { if (m.type() === "error") errors.push(label + ": " + m.text()); });
    pg.on("pageerror", (e) => errors.push(label + ": " + ((e && e.message) || e)));
  };

  const STUB = `
    window.__ART_BASE = "http://localhost:9/art/";
    window.__POSTED = [];
    const TRACKS = Array.from({ length: 36 }, (_, i) => ({
      id: "t" + (i + 1),
      path: "G:/Music/track" + (i + 1) + ".flac",
      title: "Song number " + (i + 1),
      artists: ["Artist " + (1 + (i % 6))],
      albumArtists: ["Artist " + (1 + (i % 6))],
      album: "Album " + (1 + (i % 8)),
      albumKey: "ak" + (1 + (i % 8)),
      genres: ["Genre " + (1 + (i % 4))],
      year: 2015 + (i % 9),
      trackNo: i + 1,
      discNo: 1,
      duration: 150 + i * 7,
      bitrate: 900 + i,
      sampleRate: 44100,
      rating: i % 6,
      love: i % 5 === 0,
      playCount: (i * 13) % 120,
      skipCount: 0,
      dateAdded: Date.now() - i * 86400000,
      lastPlayed: Date.now() - i * 3600000,
      artworkId: "art" + (1 + (i % 8)),
    }));
    const ALBUMS = Array.from({ length: 8 }, (_, i) => ({
      albumKey: "ak" + (i + 1), title: "Album " + (i + 1), artists: ["Artist " + (1 + (i % 6))],
      year: 2015 + i, artworkId: "art" + (i + 1),
    }));
    const ARTISTS = Array.from({ length: 6 }, (_, i) => ({ name: "Artist " + (i + 1), albumCount: 2, imageId: "art" + (i + 1) }));
    const GENRES = Array.from({ length: 4 }, (_, i) => ({ name: "Genre " + (i + 1), trackCount: 90 + i, artworkId: "art" + (i + 1) }));
    const PLAYLISTS = [
      { name: "Liked", path: "C:/p/Liked.m3u", trackCount: 22 },
      { name: "Late night drive", path: "C:/p/night.m3u", trackCount: 14 },
      { name: "Focus", path: "C:/p/focus.m3u", trackCount: 31 },
    ];
    const SETTINGS = {
      appearance: { fontFamily: "FiraCode Nerd Font", fontWeight: 500, blur: 22 },
      motion: { enabled: true, speed: "normal" },
      behaviour: { gapless: true },
      online: { slskdAddress: "127.0.0.1:5030" }, advanced: { outputDevice: "56eed4b691158c63468c9321506fddd6ccc2684c" },
      eq: { enabled: false, preset: "flat", gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] },
      replaygain: "off", preamp_db: 0, close_to_tray: false, minimize_to_tray: false, start_hidden: false,
      _startup: false, listenbrainzSaved: true,
    };
    window.ipc = {
      postMessage(msg) {
        let v; try { v = JSON.parse(msg); } catch (e) { return; }
        window.__TRACK0 = TRACKS[0];
    window.__POSTED.push({ cmd: v.cmd, args: v.args || {} });
        const reply = (data) => setTimeout(() => {
          try { window.__smp.reply(v.id, true, data); } catch (e) {}
        }, 5);
        switch (v.cmd) {
          case "settings.get": reply(SETTINGS); break;
          case "library.overview": reply({ tracks: 36, albums: 8, artists: 6, genres: 4, playlists: 3, folders: 1 }); break;
          case "library.tracks": {
            // __FIRST_CAP shortens the next answer once; __TRACKS_FAIL_AT fails that call number
            window.__TRACKS_CALLS = (window.__TRACKS_CALLS || 0) + 1;
            if (window.__TRACKS_FAIL_AT && window.__TRACKS_FAIL_AT === window.__TRACKS_CALLS) {
              setTimeout(() => { try { window.__smp.reply(v.id, false, "the library could not be read"); } catch (e) {} }, 5);
              break;
            }
            const want = v.args && v.args.limit;  // -1 means no limit, as in SQLite
            const off = (v.args && v.args.offset) || 0, lim = Math.min(want === -1 ? Infinity : (want || 200), window.__FIRST_CAP || Infinity);
            window.__FIRST_CAP = 0;
            // __SHIFT puts a new song on top; __FRESH hands back copies, like the real app's JSON
            const list = window.__SHIFT ? [Object.assign({}, TRACKS[0], { id: "tnew", title: "Brand new song", artworkId: "art3" }), ...TRACKS] : TRACKS;
            let items = list.slice(off, off + lim);
            if (window.__FRESH) items = JSON.parse(JSON.stringify(items));
            reply({ total: list.length, items }); break;
          }
          case "library.albums": reply(ALBUMS); break;
          case "library.artists": reply(ARTISTS); break;
          case "library.genres": reply(GENRES); break;
          case "library.search": reply({ tracks: TRACKS.slice(0, 3), albums: ALBUMS.slice(0, 2), artists: ARTISTS.slice(0, 2) }); break;
          case "library.loved": { const l = TRACKS.filter((t) => t.love); reply({ total: l.length, items: l }); break; }
          case "playlists.list": reply(PLAYLISTS); break;
          case "playlists.tracks": reply((v.args && v.args.path) === "C:/p/dup.m3u"
            ? { items: [0, 1, 0, 2].map((k, entry) => Object.assign({}, TRACKS[k], { entry })), missing: 0, playlistRevision: "rev-1" }
            : TRACKS.slice(0, 5)); break;
          case "player.state": reply({ trackId: TRACKS[0].id, track: TRACKS[0], playing: true, position: 63, duration: TRACKS[0].duration, volume: 0.64, shuffle: false, loop: "all", sleepTimer: null, speed: 1 }); break;
          case "player.queue": reply(window.__QUEUE_GAP
            // queue t1, t2, t3 playing t2, with t1 gone from the library
            ? { items: [Object.assign({}, TRACKS[1], { slot: 1 }), Object.assign({}, TRACKS[2], { slot: 2 })], index: 0, queueRevision: 7 }
            : { items: TRACKS.slice(0, 6).map((t, k) => Object.assign({}, t, { slot: k + 1 })), index: 0, queueRevision: 7 }); break;
          case "devices.list": reply([{ id: "d1", name: "Desktop Output (VAIO 1) (VB-Audio Matrix VAIO)", default: true }, { id: "d2", name: "Headphones", default: false }]); break;
          case "app.startup": reply({ ok: true, on: !!(v.args || {}).on }); break;
          case "app.info": reply({ version: "0.1.0", memoryMb: 42 }); break;
          case "lyrics.get": {
            const words = { synced: [{ t: 0, text: "First line" }, { t: 4, text: "Second line" }, { t: 9, text: "Third line" }], plain: null, source: "Test" };
            if (window.__HOLD_LYRICS) window.__HELD_LYRICS = () => reply(words);
            else reply(words);
            break;
          }
          case "updates.status": reply({ channel: "stable", version: "0.1.0", latest: "", pending: false }); break;
          case "updates.check": reply({ channel: "stable", version: "0.1.0", latest: "0.1.0", pending: false, message: "You are on the newest version." }); break;
          // __HOLD_PL keeps a playlist edit's answer until __HELD_PL() lets it go
          case "playlists.reorder": if (window.__HOLD_PL) window.__HELD_PL = () => reply({ ok: true }); else reply({ ok: true }); break;
          default: reply({ ok: true });
        }
      },
    };
  `;

  // stand-in artwork: one gradient tile per id
  const fakeArt = (route) => {
    const id = route.request().url().split("/art/")[1] || "0";
    let h = 0; for (const ch of id) h = (h * 31 + ch.charCodeAt(0)) >>> 0;
    const a = 180 + (h % 60), b = 40 + ((h >> 3) % 60), c = 60 + ((h >> 6) % 50);
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="120" height="120"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="rgb(${a},${b},${c})"/><stop offset="1" stop-color="rgb(${c},${a},${b})"/></linearGradient></defs><rect width="120" height="120" fill="url(#g)"/></svg>`;
    route.fulfill({ status: 200, contentType: "image/svg+xml", body: svg });
  };
  await page.route("http://localhost:9/art/**", fakeArt);

  await page.addInitScript(STUB);
  await page.setViewportSize({ width: 1280, height: 800 });
  watch(page, "main");
  await page.goto(URL, { waitUntil: "load" });
  await page.waitForTimeout(1600);
  // the real app has the native acrylic behind the transparent body; stand in for it
  await page.evaluate(() => { document.documentElement.style.background = "#1E1E2E"; });

  // Home page: Start radio needs room under the cards, and every edge is one 2px owner
  await page.evaluate(() => nav("home"));
  await page.waitForTimeout(700);
  await page.screenshot({ path: REPORTS + "ui-home.png" });
  check("icon buttons keep a name for screen readers", await page.evaluate(async () => {
    const b = document.createElement("button");
    b.innerHTML = "<svg></svg>";
    b.title = "Download";
    document.body.appendChild(b);
    await new Promise((r) => setTimeout(r, 30));
    const first = b.getAttribute("aria-label");
    b.title = "Stop";
    await new Promise((r) => setTimeout(r, 30));
    const second = b.getAttribute("aria-label");
    b.remove();
    const bare = [...document.querySelectorAll("button[data-tip]")].filter((x) => !x.textContent.trim() && !x.getAttribute("aria-label"));
    return first === "Download" && second === "Stop" && bare.length === 0;
  }));
  check("Start radio has room under the cards", await page.evaluate(() => {
    const r = document.querySelector(".radio-line"); const s = document.querySelector(".stats");
    if (!r || !s || !r.querySelector(".btn")) return false;
    return r.getBoundingClientRect().top - s.getBoundingClientRect().bottom >= 12;
  }));
  const thick = await page.evaluate(() => {
    const bad = [];
    for (const el of document.querySelectorAll("body *")) {
      const r = el.getBoundingClientRect();
      if (r.width < 4 || r.height < 4) continue;
      const cs = getComputedStyle(el);
      if (cs.visibility === "hidden" || cs.display === "none" || +cs.opacity === 0) continue;
      const bt = cs.borderTopStyle === "none" ? 0 : (parseFloat(cs.borderTopWidth) || 0);
      const m = cs.boxShadow.match(/(?:rgba?\([^)]*\)|color\([^)]*\)) 0px 0px 0px ([\d.]+)px inset/);
      const ring = m ? parseFloat(m[1]) : 0;
      const w = Math.max(bt, ring);
      if (w > 2.1) bad.push((typeof el.className === "string" && el.className.trim() ? el.className.trim().split(/\s+/)[0] : el.tagName) + " " + w + "px");
    }
    return bad.slice(0, 10);
  });
  check("no edge thicker than 2px", thick.length === 0);
  if (thick.length) results["thick edges"] = thick.join(", ");
  check("count tiles have an edge and no flat fill", await page.evaluate(() => {
    const t = [...document.querySelectorAll(".stats .stat")];
    return t.length === 4 && t.every((n) => n.classList.contains("eframe") && getComputedStyle(n).backgroundColor === "rgba(0, 0, 0, 0)");
  }));
  check("gap under the heading matches the tile gap", await page.evaluate(() => {
    const h = document.querySelector(".page-head"), s = document.querySelector(".stats");
    return !!h && !!s && s.getBoundingClientRect().top - h.getBoundingClientRect().bottom <= 12;
  }));
  check("count tiles open their page", await page.evaluate(async () => {
    document.querySelectorAll(".stats .stat")[1].click();
    await new Promise((r) => setTimeout(r, 300));
    const ok = S.page === "artists";
    nav("home");
    await new Promise((r) => setTimeout(r, 300));
    return ok;
  }));
  check("tab lines touch the dock top and bottom", await page.evaluate(() => {
    const dock = document.querySelector("#tabs").getBoundingClientRect();
    const t = document.querySelectorAll("#tabs .tab")[1];
    const cs = getComputedStyle(t, "::before");
    const tr = t.getBoundingClientRect();
    return cs.content !== "none" && Math.abs(tr.top - dock.top) <= 2.01 && Math.abs(dock.bottom - tr.bottom) <= 2.01
      && parseFloat(cs.top) === 0 && parseFloat(cs.bottom) === 0;
  }));
  check("every tab fits at 1280 wide", await page.evaluate(() => {
    const d = document.querySelector("#tabs"); return d.scrollWidth <= d.clientWidth + 1;
  }));
  check("play bar stars are bigger", await page.evaluate(() => {
    const s = document.querySelector("#rating .star"); return !!s && s.getBoundingClientRect().width >= 13.5;
  }));
  check("play bar buttons are a quarter bigger", await page.evaluate(() => {
    const b = document.querySelector("#nextBtn").getBoundingClientRect();
    const love = document.querySelector("#loveBtn").getBoundingClientRect();
    return b.width >= 37 && love.width >= 33;
  }));
  const zoomSets = async (key) => {
    await page.keyboard.press(key);
    await page.waitForTimeout(60);
    return page.evaluate(() => { const z = window.__POSTED.filter((m) => m.cmd === "settings.set" && m.args.key === "appearance.zoom").pop(); return z ? z.args.value : null; });
  };
  const zin = await zoomSets("Control+Equal");
  const zout = await zoomSets("Control+Minus");
  const zreset = await zoomSets("Control+Digit0");
  check("Ctrl plus, minus and 0 zoom", zin === 1.1 && zout === 1 && zreset === 1);
  check("picking a taken bar spot swaps the groups", await page.evaluate(() => {
    setBarSlot("utils", "left");
    const l = barLayoutNow();
    const np = document.querySelector("#playbar .np"), ut = document.querySelector("#playbar .utils");
    const ok = l.utils === "left" && l.np === "right" && ut.getBoundingClientRect().left < np.getBoundingClientRect().left
      && Math.abs(ut.getBoundingClientRect().top - np.getBoundingClientRect().top) < 30;
    setBarSlot("utils", "right");
    return ok && barLayoutNow().np === "left";
  }));
  check("colour presets change the accent", await page.evaluate(() => {
    setSetting("appearance.colors", Object.assign(colorsNow(), { preset: "peach", from: "#FAB387", to: "#F38BA8" }));
    const a = getComputedStyle(document.documentElement).getPropertyValue("--blue").trim().toUpperCase();
    const stop = document.querySelector("#wave-grad stop").getAttribute("stop-color").toUpperCase();
    setSetting("appearance.colors", Object.assign({}, COLOR_DEFAULT));
    return a === "#FAB387" && stop === "#FAB387" && getComputedStyle(document.documentElement).getPropertyValue("--blue").trim().toUpperCase() === "#89B4FA";
  }));
  check("own title bar shows only when picked", await page.evaluate(() => {
    const vis = () => getComputedStyle(document.querySelector("#appbar")).display !== "none";
    const before = vis();
    setSetting("appearance.titleBar", "app");
    const on = vis();
    document.querySelector("#winMax").click();
    const posted = window.__POSTED.some((m) => m.cmd === "window.maximize");
    setSetting("appearance.titleBar", "native");
    return !before && on && posted && !vis();
  }));

  // Songs page
  await page.evaluate(() => nav("songs"));
  await page.waitForTimeout(600);
  await page.screenshot({ path: REPORTS + "ui-songs.png" });
  await page.screenshot({ path: REPORTS + "ui-songs-head.png", clip: await page.evaluate(() => {
    const r = document.querySelector(".tbl-head").getBoundingClientRect();
    return { x: r.left, y: r.top, width: r.width, height: r.height };
  }) });
  const head = await page.evaluate(() => {
    const h = document.querySelector(".tbl-head"); const hr = h.getBoundingClientRect();
    const cells = [...h.children];
    const row = document.querySelector("#page .tbl-row");
    const lines = cells.slice(0, -1).map((c) => c.querySelector(".col-resizer")).map((g) => g && g.getBoundingClientRect());
    const mid = cells.filter((c) => c.classList.contains("c-mid")).map((c) => {
      const t = c.querySelector(".h-label") || c; const range = document.createRange(); range.selectNodeContents(t);
      const tr = range.getBoundingClientRect(); const cr = c.getBoundingClientRect();
      return Math.abs((tr.left + tr.right) / 2 - (cr.left + cr.right) / 2);
    });
    const align = row ? cells.map((c) => {
      const rc = row.querySelector(`[data-col="${c.dataset.col}"]`); if (!rc) return 99;
      const a = c.getBoundingClientRect(), b = rc.getBoundingClientRect();
      return Math.max(Math.abs(a.left - b.left), Math.abs(a.right - b.right));
    }) : [99];
    return {
      numGrip: !!h.querySelector('[data-col="num"] .col-resizer'),
      full: lines.every((r) => r && Math.abs(r.top - (hr.top + 2)) <= 0.5 && Math.abs(r.bottom - (hr.bottom - 2)) <= 0.5),
      mid: Math.max(0, ...mid), midCount: mid.length,
      align: Math.max(...align),
    };
  });
  check("# has its own drag line", head.numGrip);
  check("column lines touch top and bottom", head.full);
  check("short column labels are centred", head.midCount >= 4 && head.mid <= 1);
  check("header lines up with the rows", head.align <= 0.5);
  check("long text ends in dots", await page.evaluate(() => {
    const cells = [...document.querySelectorAll("#page .tbl-row > .c-text")];
    return cells.length > 0 && cells.every((c) => { const cs = getComputedStyle(c); return cs.display === "block" && cs.textOverflow === "ellipsis"; });
  }));
  if (head.align > 0.5) results["header vs row"] = head.align;
  // drag the line after Time and see the column grow in the header and the rows
  const grip = await page.evaluate(() => {
    const g = document.querySelector('.tbl-head [data-col="dur"] .col-resizer'); if (!g) return null;
    const r = g.getBoundingClientRect(); return { x: r.right - 2, y: r.top + r.height / 2 };
  });
  if (grip) {
    const before = await page.evaluate(() => document.querySelector('.tbl-head [data-col="dur"]').getBoundingClientRect().width);
    await page.mouse.move(grip.x, grip.y); await page.mouse.down();
    await page.mouse.move(grip.x + 30, grip.y, { steps: 5 }); await page.mouse.up();
    await page.waitForTimeout(100);
    const after = await page.evaluate(() => ({
      h: document.querySelector('.tbl-head [data-col="dur"]').getBoundingClientRect().width,
      r: document.querySelector('#page .tbl-row [data-col="dur"]').getBoundingClientRect().width,
    }));
    check("dragging a line resizes the column", after.h - before >= 25 && Math.abs(after.h - after.r) <= 0.5);
    results["drag width"] = `${Math.round(before)} -> ${Math.round(after.h)} (row ${Math.round(after.r)})`;
    await page.evaluate(() => { localStorage.removeItem("smp.colWidths"); });
  } else check("dragging a line resizes the column", false);

  // Right-click a header: size the album column to its text, so nothing is cut off
  const fit = await page.evaluate(async () => {
    const cell = document.querySelector('.tbl-head [data-col="album"]');
    const rowCell = document.querySelector('#page .tbl-row [data-col="album"]');
    if (!cell || !rowCell) return { missing: true };
    const before = cell.getBoundingClientRect().width;
    const from = window.__POSTED.length;
    cell.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: 320, clientY: 120 }));
    const open = window.__POSTED.slice(from).filter((m) => m.cmd === "popup.open").pop();
    if (!open) return { noMenu: true };
    const labels = (open.args.items || []).map((it) => it.label || "");
    const fitItem = (open.args.items || []).find((it) => /Size this column/.test(it.label || ""));
    if (!fitItem) return { noItem: true, labels };
    window.__smp.event("popup.picked", { token: open.args.token, id: fitItem.id });
    await new Promise((r) => setTimeout(r, 80));
    const after = cell.getBoundingClientRect().width;
    const rowAfter = rowCell.getBoundingClientRect().width;
    const cut = [...document.querySelectorAll('#page .tbl-row [data-col="album"]')]
      .filter((c) => c.scrollWidth > c.clientWidth + 1).length;
    const saved = JSON.parse(localStorage.getItem("smp.colWidths") || "{}");
    return { before, after, rowAfter, cut, saved: saved.album, labels };
  });
  check("right-click sizes a column to its text", !fit.missing && !fit.noMenu && !fit.noItem
    && fit.after > 0 && Math.abs(fit.after - fit.rowAfter) <= 0.5 && fit.cut === 0 && !!fit.saved);
  if (!fit.missing) results["fit width"] = `${Math.round(fit.before || 0)} -> ${Math.round(fit.after || 0)} (row ${Math.round(fit.rowAfter || 0)}, cut ${fit.cut})`;
  await page.evaluate(() => { localStorage.removeItem("smp.colWidths"); });

  // Now playing page, with visualizer bars
  await page.evaluate(() => {
    window.__smp.event("viz", { bars: Array.from({ length: 28 }, (_, i) => 0.2 + 0.8 * Math.abs(Math.sin(i * 0.9))) });
    openNp();
  });
  await page.waitForTimeout(500);
  await page.screenshot({ path: REPORTS + "ui-now-playing.png" });
  check("now playing page opens", await page.evaluate(() => !document.querySelector("#npPage").classList.contains("hidden")));
  check("big artwork gets its source", await page.evaluate(() => {
    const a = document.querySelector("#npArtBig");
    return a && a.getAttribute("src") && a.complete && a.naturalWidth > 0;
  }));
  check("the lyrics sit on a solid card", await page.evaluate(() => {
    const box = document.querySelector("#lyricsBox");
    if (!box) return false;
    const s = getComputedStyle(box);
    const bg = s.backgroundColor || "";
    return s.borderTopWidth === "2px" && bg.startsWith("rgb") && !/,\s*0(\.0+)?\)/.test(bg);
  }));
  check("the lyrics button opens the words", await page.evaluate(async () => {
    closeNp();
    const btn = document.querySelector("#lyricsBtn");
    if (!btn) return false;
    btn.click();
    await new Promise((r) => setTimeout(r, 800));
    return !document.querySelector("#npPage").classList.contains("hidden")
      && !!document.querySelector("#lyricsScroll .lyric-line.now");
  }));
  check("a refresh while looking still shows the words", await page.evaluate(async () => {
    closeNp();
    window.__HOLD_LYRICS = true;
    window.__HELD_LYRICS = null;
    const btn = document.querySelector("#lyricsBtn");
    if (!btn) return false;
    btn.click();
    await new Promise((r) => setTimeout(r, 40));
    const looking = document.querySelector("#lyricsScroll").textContent.includes("Looking for lyrics");
    const headerCleared = document.querySelector("#lyricsSource").textContent === "";
    // The player replaces the song object on every update. The same song must
    // still accept the words that were already on the way.
    window.__smp.event("track.updated", { id: window.__TRACK0.id, love: true });
    window.__smp.event("player.state", { track: Object.assign({}, window.__TRACK0), playing: true, position: 63, duration: window.__TRACK0.duration, volume: 0.64, shuffle: false, loop: "all", speed: 1 });
    if (window.__HELD_LYRICS) window.__HELD_LYRICS();
    window.__HOLD_LYRICS = false;
    await new Promise((r) => setTimeout(r, 80));
    const box = document.querySelector("#lyricsScroll");
    return looking && headerCleared && !!box.querySelector(".lyric-line") && !box.textContent.includes("Looking for lyrics");
  }));
  check("clicking a lyric asks to jump there", await page.evaluate(async () => {
    const from = window.__POSTED.length;
    const line = document.querySelector("#lyricsScroll .lyric-line");
    if (!line) return false;
    line.click();
    await new Promise((r) => setTimeout(r, 80));
    return window.__POSTED.slice(from).some((m) => m.cmd === "player.seek");
  }));
  await page.evaluate(() => closeNp());

  // Likes page lists the hearted songs
  await page.evaluate(() => nav("likes"));
  await page.waitForTimeout(500);
  await page.screenshot({ path: REPORTS + "ui-likes.png" });
  check("Likes tab is in the bar", await page.evaluate(() => !!document.querySelector('#tabs .tab[data-page="likes"]')));
  check("Likes page lists only hearted songs", await page.evaluate(() =>
    document.querySelectorAll("#page .rows .row").length === 8));

  // a whole playlist goes into the queue from its menu, by path, never song by song
  check("a playlist's menu queues it whole", await page.evaluate(async () => {
    nav("playlists");
    await new Promise((r) => setTimeout(r, 400));
    const row = document.querySelector("#page .rows .row");
    if (!row) return false;
    const picks = {};
    for (const label of ["Play next", "Add to queue"]) {
      const from = window.__POSTED.length;
      row.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 300, clientY: 300 }));
      await new Promise((r) => setTimeout(r, 50));
      const open = window.__POSTED.slice(from).filter((m) => m.cmd === "popup.open").pop();
      const item = open && (open.args.items || []).find((m) => m.label === label);
      if (!item) return false;
      window.__smp.event("popup.picked", { token: open.args.token, id: item.id });
      await new Promise((r) => setTimeout(r, 100));
      picks[label] = window.__POSTED.slice(from);
    }
    const one = (msgs, next, text) => {
      const sent = msgs.filter((m) => m.cmd.startsWith("player."));
      const told = msgs.filter((m) => m.cmd === "toast.show").pop();
      return sent.length === 1 && sent[0].cmd === "player.queueAdd" && sent[0].args.playlist === "C:/p/Liked.m3u"
        && sent[0].args.next === next && !("trackIds" in sent[0].args)
        && !!told && told.args.title === "Liked" && told.args.text === text;
    };
    return one(picks["Play next"], true, "Plays next") && one(picks["Add to queue"], false, "Added to the queue");
  }));

  // Shuffle plays every song once in a mixed order from the first; with the
  // player's own shuffle on it gets the list as it is; Shuffle all reads every page
  check("Shuffle plays the whole list in a mixed order", await page.evaluate(async () => {
    const real = Math.random;
    let seed = 7;
    Math.random = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };
    const lastPlay = (from) => window.__POSTED.slice(from).filter((m) => m.cmd === "player.play").pop();
    try {
      nav("likes");
      await new Promise((r) => setTimeout(r, 400));
      const likes = [...document.querySelectorAll("#page .rows .row")].map((r) => r.dataset.id);
      const btn = [...document.querySelectorAll("#page button")].find((b) => /Shuffle/.test(b.textContent));
      S.player.shuffle = false;
      let from = window.__POSTED.length;
      btn.click();
      await new Promise((r) => setTimeout(r, 100));
      const off = lastPlay(from);
      const mixed = !!off && off.args.startIndex === 0
        && [...off.args.trackIds].sort().join() === [...likes].sort().join()
        && off.args.trackIds.join() !== likes.join();
      S.player.shuffle = true;
      from = window.__POSTED.length;
      btn.click();
      await new Promise((r) => setTimeout(r, 100));
      const on = lastPlay(from);
      const handedOver = !!on && on.args.trackIds.join() === likes.join();
      S.player.shuffle = false;
      nav("songs");
      await new Promise((r) => setTimeout(r, 500));
      const shuffleAll = async (firstCap, failAt) => {
        window.__TRACKS_CALLS = 0;
        window.__TRACKS_FAIL_AT = failAt;
        window.__FIRST_CAP = firstCap;
        const start = window.__POSTED.length;
        [...document.querySelectorAll("#page button")].find((b) => /Shuffle all/.test(b.textContent)).click();
        await new Promise((r) => setTimeout(r, 300));
        const reads = window.__POSTED.slice(start).filter((m) => m.cmd === "library.tracks").map((m) => m.args);
        return { play: lastPlay(start), reads };
      };
      const whole = (p) => !!p && p.args.startIndex === 0 && new Set(p.args.trackIds).size === 36 && p.args.trackIds.length === 36;
      const one = await shuffleAll(0, 0);
      const two = await shuffleAll(10, 0);
      const failed = await shuffleAll(10, 2);
      return mixed && handedOver
        && whole(one.play) && one.reads.length === 1
        && whole(two.play) && two.reads.length === 2 && two.reads[1].offset === 0 && two.reads[1].limit === -1
        && !failed.play;
    } finally {
      Math.random = real;
      window.__FIRST_CAP = 0;
      window.__TRACKS_FAIL_AT = 0;
      S.player.shuffle = false;
    }
  }));

  // a queued song missing from the library: the drawer still acts on the right slot
  check("queue Remove and highlight follow the queue slot", await page.evaluate(async () => {
    window.__QUEUE_GAP = true;
    try {
      await renderQueue();
      const rows = document.querySelectorAll("#queueBody .row");
      if (rows.length !== 2 || !rows[0].classList.contains("playing") || rows[1].classList.contains("playing")) return false;
      const from = window.__POSTED.length;
      rows[1].dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, clientX: 300, clientY: 300 }));
      await new Promise((r) => setTimeout(r, 50));
      const open = window.__POSTED.slice(from).filter((m) => m.cmd === "popup.open").pop();
      const remove = open && (open.args.items || []).find((m) => /Remove from queue/.test(m.label));
      if (!remove) return false;
      window.__smp.event("popup.picked", { token: open.args.token, id: remove.id });
      await new Promise((r) => setTimeout(r, 100));
      const p = window.__POSTED.slice(from).filter((m) => m.cmd === "player.queueRemove").pop();
      if (!p || JSON.stringify(p.args.indexes) !== "[2]") return false;
      // playing the drawer's own list replaces the queue: the drawer asks again
      S.queueOpen = true;
      const before = window.__POSTED.length;
      document.querySelectorAll("#queueBody .row")[0].dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
      await new Promise((r) => setTimeout(r, 100));
      const after = window.__POSTED.slice(before).map((m) => m.cmd);
      return after.includes("player.play") && after.indexOf("player.queue") > after.indexOf("player.play");
    } finally {
      window.__QUEUE_GAP = false;
    }
  }) === true);

  // a playlist can hold the same song twice: playing a row starts at that row
  check("a repeated song plays from the row picked", await page.evaluate(async () => {
    nav("playlist", { path: "C:/p/dup.m3u" });
    await new Promise((r) => setTimeout(r, 400));
    const rows = document.querySelectorAll("#page .rows .row");
    if (rows.length !== 4) return false;
    const from = window.__POSTED.length;
    rows[2].dispatchEvent(new MouseEvent("dblclick", { bubbles: true }));
    await new Promise((r) => setTimeout(r, 50));
    const p = window.__POSTED.slice(from).filter((m) => m.cmd === "player.play").pop();
    return !!p && p.args.startIndex === 2 && p.args.trackIds.join() === "t1,t2,t1,t3";
  }));

  // playlist drags name the file the rows were drawn from (playlistRevision);
  // plain text is never a line number, and a drag from an older drawing only
  // reloads the page
  const plDrop = (data) => page.evaluate(async (data) => {
    const rows = document.querySelectorAll("#page .rows .row");
    const dt = new DataTransfer();
    Object.entries(data).forEach(([type, value]) => dt.setData(type, value));
    const from = window.__POSTED.length;
    rows[0].dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: dt }));
    rows[0].dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: dt }));
    await new Promise((r) => setTimeout(r, 300));
    const sent = window.__POSTED.slice(from);
    return { reorder: sent.filter((m) => m.cmd === "playlists.reorder").map((m) => m.args), reread: sent.some((m) => m.cmd === "playlists.tracks") };
  }, data);
  const ROW = "application/x-smp-playlist-row";
  const textDrop = await plDrop({ "text/plain": "1" });
  check("a plain text drop never reorders a playlist", textDrop.reorder.length === 0, JSON.stringify(textDrop));
  const rowDrop = await plDrop({ [ROW]: JSON.stringify({ path: "C:/p/dup.m3u", rev: "rev-1", line: 2 }) });
  check("a playlist drag sends the revision its rows were drawn from",
    rowDrop.reorder.length === 1 && rowDrop.reorder[0].from === 2 && rowDrop.reorder[0].to === 0 &&
    rowDrop.reorder[0].playlistRevision === "rev-1" && rowDrop.reorder[0].path === "C:/p/dup.m3u", JSON.stringify(rowDrop));
  await page.waitForTimeout(300);
  const oldDrop = await plDrop({ [ROW]: JSON.stringify({ path: "C:/p/dup.m3u", rev: "rev-0", line: 2 }) });
  check("a drag from an older drawing only reloads the playlist", oldDrop.reorder.length === 0 && oldDrop.reread, JSON.stringify(oldDrop));
  // a late answer to a playlist edit never takes the owner away from where they went
  await page.waitForTimeout(300);
  await page.evaluate(() => { window.__HOLD_PL = true; window.__HELD_PL = null; });
  await plDrop({ [ROW]: JSON.stringify({ path: "C:/p/dup.m3u", rev: "rev-1", line: 2 }) });
  const lateEdit = await page.evaluate(async () => {
    nav("songs");
    await new Promise((r) => setTimeout(r, 200));
    const held = !!window.__HELD_PL;
    window.__HOLD_PL = false;
    if (held) window.__HELD_PL();
    await new Promise((r) => setTimeout(r, 400));
    return { held, page: S.page };
  });
  check("a late playlist edit answer leaves the owner on the page they went to", lateEdit.held && lateEdit.page === "songs", JSON.stringify(lateEdit));

  // page changes never show a blank page
  check("pages swap without a blank frame", await page.evaluate(async () => {
    let blank = false;
    const obs = new MutationObserver(() => {
      const pg = document.querySelector("#page");
      if (!pg || pg.children.length === 0) blank = true;
    });
    obs.observe(document.querySelector("#app") || document.body, { childList: true, subtree: true });
    for (const pg of ["home", "albums", "artists", "likes", "playlists", "songs"]) {
      nav(pg);
      await new Promise((r) => setTimeout(r, 300));
    }
    window.__smp.event("library.changed", {});
    await new Promise((r) => setTimeout(r, 700));
    obs.disconnect();
    return !blank;
  }));
  check("songs rows are kept while scrolling", await page.evaluate(async () => {
    const sc = document.querySelector("#page .tbl-scroll");
    const first = document.querySelector("#page .tbl-row[data-i='12']");
    sc.scrollTop = 30;
    await new Promise((r) => setTimeout(r, 120));
    return !!first && first.isConnected;
  }));

  // a library refresh keeps every unchanged row, and only moves rows when a song lands on top
  check("library refresh keeps unchanged rows", await page.evaluate(async () => {
    const wait = (ms) => new Promise((r) => setTimeout(r, ms));
    document.querySelector("#page .tbl-scroll").scrollTop = 0;
    await wait(150);
    const before = new Map([...document.querySelectorAll("#page .tbl-row")].map((r) => [r.dataset.id, r]));
    window.__FRESH = true;
    window.__smp.event("library.changed", {});
    await wait(900);
    const after = [...document.querySelectorAll("#page .tbl-row")];
    return after.length > 10 && after.every((r) => before.get(r.dataset.id) === r);
  }));
  check("a new song on top moves rows instead of rebuilding them", await page.evaluate(async () => {
    const wait = (ms) => new Promise((r) => setTimeout(r, ms));
    const before = new Map([...document.querySelectorAll("#page .tbl-row")].map((r) => [r.dataset.id, r]));
    window.__SHIFT = true;
    window.__smp.event("library.changed", {});
    await wait(900);
    const after = [...document.querySelectorAll("#page .tbl-row")];
    const fresh = after.filter((r) => before.get(r.dataset.id) !== r).map((r) => r.dataset.id);
    const t1 = after.find((r) => r.dataset.id === "t1");
    const ok = after[0].dataset.id === "tnew" && fresh.length === 1 && fresh[0] === "tnew" && t1 && t1.dataset.i === "1";
    window.__SHIFT = false;
    window.__smp.event("library.changed", {});
    await wait(900);
    window.__FRESH = false;
    return ok;
  }));

  // likes, ratings and playlist adds each say what they did, with the song's name and cover
  {
    const toastAfter = (fn) => page.evaluate(async (src) => {
      const n = window.__POSTED.length;
      await (0, eval)(src)();
      await new Promise((r) => setTimeout(r, 60));
      const m = window.__POSTED.slice(n).filter((x) => x.cmd === "toast.show").pop();
      return m ? m.args : null;
    }, fn);
    const love = await toastAfter("() => setLove(['t2'], true)");
    check("liking a song says so", !!love && love.title === "Song number 2" && love.text === "Added to Likes" && love.art === "art2");
    const unlove = await toastAfter("() => setLove(['t2'], false)");
    check("unliking a song says so", !!unlove && unlove.text === "Removed from Likes");
    const rate = await toastAfter("() => setRating(['t3'], 4)");
    check("rating a song says the stars", !!rate && rate.title === "Song number 3" && rate.text === "Rated 4 stars");
    const one = await toastAfter("() => setRating(['t3'], 1)");
    check("one star reads as one star", !!one && one.text === "Rated 1 star");
    const pl = await toastAfter("() => addToPlaylist(['t1'], { name: 'Late night drive', path: 'C:/p/night.m3u' })");
    check("adding to a playlist names the playlist", !!pl && pl.title === "Song number 1" && pl.text === "Added to Late night drive");
    const many = await toastAfter("() => setLove(['t4', 't5', 't6'], true)");
    check("several songs read as a count", !!many && many.title === "3 songs");
    const q = await toastAfter("() => addToQueue(['t7'])");
    check("adding to the queue names the song", !!q && q.title === "Song number 7" && q.text === "Added to the queue");
    const failed = await toastAfter("() => window.__smp.event('download.progress', { jobId: 'x', title: 'Night Bus', mode: 'play', state: 'error', label: 'YouTube could not be reached.' })");
    check("an online song that cannot play says why", !!failed && failed.title === "Could not play it" && failed.text === "Night Bus: YouTube could not be reached.", JSON.stringify(failed));
    const unqueued = await toastAfter("() => window.__smp.event('download.progress', { jobId: 'x', title: 'Night Bus', mode: 'play', queueKind: 'next', state: 'error', label: 'YouTube could not be reached.' })");
    const moved = await toastAfter("() => window.__smp.event('download.progress', { jobId: 'y', title: 'Old Pick', mode: 'play', queueKind: null, state: 'error', label: 'x' })");
    check("a song the user moved on from fails quietly", !moved || !/Old Pick/.test(JSON.stringify(moved)), JSON.stringify(moved));
    check("a song that cannot join the queue says so", !!unqueued && unqueued.title === "Could not add it to the queue", JSON.stringify(unqueued));
  }

  // column headers: flat in the band, no box per column; hover turns the label
  // blue to mauve and draws a 2px blue to mauve line under it, fill unchanged
  {
    const hd = page.locator("#page .tbl-head .sortable.c-artist").first();
    const look = () => page.evaluate(() => {
      const h = document.querySelector("#page .tbl-head .sortable.c-artist");
      const b = getComputedStyle(h, "::before"), a = getComputedStyle(h, "::after"), c = getComputedStyle(h);
      const lab = getComputedStyle(h.querySelector(".h-label"));
      return { box: b.content !== "none" && b.content !== "normal" ? b.borderTopWidth : "none", fill: c.backgroundColor,
        lineOp: a.opacity, lineH: a.height, lineBg: a.backgroundImage, labBg: lab.backgroundImage };
    });
    const rest = await look();
    await hd.hover();
    await page.waitForTimeout(250);
    const hov = await look();
    await page.mouse.move(5, 5);
    check("column headers have no box of their own", rest.box === "none" && rest.lineOp === "0" && !/gradient/.test(rest.labBg));
    check("column header hover is a blue to mauve label and line", hov.lineOp === "1" && hov.lineH === "2px" && /gradient/.test(hov.lineBg) && /gradient/.test(hov.labBg));
    check("column header hover keeps the same fill", rest.fill === hov.fill);
    // the sort is saved with the settings, so it is still there after a restart
    await page.evaluate(() => { window.__POSTED.length = 0; });
    await page.locator("#page .tbl-head .sortable.c-date").first().click().catch(() => {});
    await page.waitForTimeout(200);
    const saved = await page.evaluate(() => { const z = window.__POSTED.filter((m) => m.cmd === "settings.set" && m.args.key === "behaviour.songsSort").pop(); return z ? z.args.value : null; });
    check("the songs sort is saved", saved === "dateAdded:desc", String(saved));
    await page.locator("#page .tbl-head .sortable.c-title").first().click().catch(() => {});
    await page.waitForTimeout(200);
  await hd.hover();
  await page.waitForTimeout(250);
  await page.screenshot({ path: REPORTS + "ui-songs-head-hover.png", clip: await page.evaluate(() => {
    const r = document.querySelector(".tbl-head").getBoundingClientRect();
    return { x: r.left, y: r.top - 4, width: Math.min(r.width, 640), height: r.height + 40 };
  }) });
  await page.mouse.move(5, 5);
  }

  // a refresh of the page on screen keeps the old page up until the new covers are painted
  await page.route("http://localhost:9/art/**", async (route) => {
    await new Promise((r) => setTimeout(r, 60));
    route.fulfill({ status: 200, contentType: "image/png", body: Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkqPv/HwAFhAJ/wlseKgAAAABJRU5ErkJggg==", "base64") });
  });
  await page.evaluate(() => nav("albums"));
  await page.waitForTimeout(900);
  check("refresh never shows an empty cover", await page.evaluate(async () => {
    const before = document.querySelectorAll("#page img").length;
    if (!before) return false;
    let bad = 0, swaps = 0;
    const obs = new MutationObserver(() => {
      const pg = document.querySelector("#page");
      if (pg && !pg._seen) {
        pg._seen = true; swaps++;
        pg.querySelectorAll("img").forEach((i) => { if (!(i.complete && i.naturalWidth)) bad++; });
      }
    });
    document.querySelector("#page")._seen = true;
    obs.observe(document.querySelector("#page").parentNode, { childList: true });
    window.__smp.event("library.changed", {});
    await new Promise((r) => setTimeout(r, 1500));
    obs.disconnect();
    return swaps === 1 && bad === 0;
  }));
  await page.unroute("http://localhost:9/art/**");
  await page.route("http://localhost:9/art/**", fakeArt);

  // Settings page
  await page.evaluate(() => nav("settings"));
  await page.waitForTimeout(400);
  await page.screenshot({ path: REPORTS + "ui-settings.png" });
  const setLook = await page.evaluate(() => {
    const ctl = [...document.querySelectorAll(".settings-section :is(.combo, .tog, .btn, .txtbox, .hexchip, .swatch)")];
    // A real 2px edge on all four sides with the fill clipped inside it, and
    // no ring or inset shadow. The selected colour swatch alone keeps its
    // marker: two outer zero-blur layers, 2px base and 4px surface 2.
    const MARK = "rgb(30, 30, 46) 0px 0px 0px 2px, rgb(88, 91, 112) 0px 0px 0px 4px";
    const SIDES = ["Top", "Right", "Bottom", "Left"];
    const bad = ctl.filter((c) => {
      const cs = getComputedStyle(c);
      const edged = SIDES.every((x) => cs["border" + x + "Width"] === "2px" && cs["border" + x + "Style"] === "solid");
      const clipped = cs.backgroundClip.split(",")[0].trim() === "padding-box";
      const ring = !(cs.outlineStyle === "none" || cs.outlineWidth === "0px");
      const shadow = c.matches(".swatch.on") ? cs.boxShadow !== MARK : cs.boxShadow !== "none";
      return !edged || !clipped || ring || shadow;
    });
    const marked = ctl.filter((c) => getComputedStyle(c).boxShadow !== "none").map((c) => c.className);
    const secs = [...document.querySelectorAll(".settings-section")];
    // Sections are unboxed: no edge, shadow or fill of their own.
    const boxed = secs.filter((x) => {
      const cs = getComputedStyle(x);
      return SIDES.some((y) => cs["border" + y + "Width"] !== "0px") || cs.boxShadow !== "none" ||
        cs.backgroundColor !== "rgba(0, 0, 0, 0)" || cs.backgroundImage !== "none";
    }).map((x) => x.id);
    const rows = [...document.querySelectorAll(".settings-section .srow")];
    const names = rows.map((r) => (r.querySelector(".name") || {}).textContent || "");
    const dev = rows.find((r) => /Output device/.test(r.textContent));
    const lb = document.querySelector('.settings-section input[aria-label="ListenBrainz token"]');
    const dc = document.querySelector('.settings-section input[aria-label="Discord application ID"]');
    const dcRow = rows.some((r) => /Show what you play on Discord/.test(r.textContent));
    const underArrow = [...document.querySelectorAll(".settings-section .combo")].filter((c) => { const rg = document.createRange(); rg.selectNodeContents(c); const t = [...rg.getClientRects()].pop(); const r = c.getBoundingClientRect(); const cs = getComputedStyle(c); if (c.scrollWidth > c.clientWidth) return cs.textOverflow !== "ellipsis" || cs.overflowX !== "hidden" || /flex/.test(cs.display); return t && t.right > r.right - parseFloat(cs.paddingRight) + 1; }).map((c) => c.textContent);
    const spill = ctl.filter((c) => { const s = c.closest(".settings-section").getBoundingClientRect(), r = c.getBoundingClientRect(); return r.width > 0 && (r.right > s.right - 2 || r.left < s.left + 2); }).map((c) => c.textContent || c.className);
    return { ctl: ctl.length, bad: bad.map((c) => c.className), boxed, marked, names,
      dev: dev ? dev.querySelector(".combo").textContent : "", lbType: lb && lb.type, lbVal: lb && lb.value, lbHint: lb && lb.placeholder, dcBox: !!dc, dcRow, spill, underArrow };
  });
  results["settings look"] = JSON.stringify({ ctl: setLook.ctl, bad: setLook.bad, boxed: setLook.boxed, marked: setLook.marked });
  check("every settings control has a real 2px edge", setLook.ctl > 30 && setLook.bad.length === 0, JSON.stringify(setLook.bad));
  const unnamed = await page.evaluate(() => [...document.querySelectorAll('.settings-section .srow')].flatMap((r) =>
    [...r.querySelectorAll('[role="switch"], input[type="range"]')]
      .filter((c) => c.getAttribute("aria-label") !== r.querySelector(".name").textContent)
      .map((c) => r.querySelector(".name").textContent + ": " + c.getAttribute("aria-label"))));
  check("every switch and slider is named after its setting", unnamed.length === 0, JSON.stringify(unnamed));
  check("settings sections are unboxed", setLook.boxed.length === 0, JSON.stringify(setLook.boxed));
  check("only the selected colour swatch has the marker", setLook.marked.length === 1 && /\bswatch\b/.test(setLook.marked[0]) && /\bon\b/.test(setLook.marked[0]), JSON.stringify(setLook.marked));

  // Row lines: a straight 1px line inset 12px at the top of each row after
  // another. Hovering or keyboard-focusing a row fades the two lines beside it
  // and shows its rounded 2px blue to mauve edge instead, with no fill.
  const lineRows = await page.evaluate(() => {
    const vis = (r) => !!r && r.classList.contains("srow") && !r.hidden && r.offsetParent !== null;
    const one = (r) => r.querySelectorAll(".combo, .tog, .btn, .txtbox, .swatch, input, button, select").length === 1;
    for (const r2 of document.querySelectorAll(".settings-section .srow")) {
      const r1 = r2.previousElementSibling, r3 = r2.nextElementSibling;
      if (vis(r1) && vis(r2) && vis(r3) && one(r1) && one(r2)) {
        r1.dataset.lineTest = "1"; r2.dataset.lineTest = "2"; r3.dataset.lineTest = "3";
        return true;
      }
    }
    return false;
  });
  const lineLook = () => page.evaluate(() => {
    const at = (n) => document.querySelector('[data-line-test="' + n + '"]');
    const pseudo = (r, which) => {
      const cs = getComputedStyle(r, which);
      return { content: cs.content, op: cs.opacity, h: cs.height, l: cs.left, r: cs.right, rad: cs.borderTopLeftRadius,
        bg: cs.backgroundColor, img: cs.backgroundImage, pad: cs.paddingTop, tf: cs.transform };
    };
    return { above: pseudo(at(2), "::before"), below: pseudo(at(3), "::before"), edge: pseudo(at(2), "::after"),
      fill: getComputedStyle(at(2)).backgroundColor, rowRad: getComputedStyle(at(2)).borderTopLeftRadius,
      focus: !!document.activeElement && at(2).contains(document.activeElement) };
  });
  const lineAtRest = (x) => x.content !== "none" && x.op === "1" && x.h === "1px" && x.l === "12px" && x.r === "12px" &&
    x.rad === "0px" && x.tf === "none" && x.bg !== "rgba(0, 0, 0, 0)";
  const restLook = (v) => lineAtRest(v.above) && lineAtRest(v.below) && v.edge.op === "0" && v.fill === "rgba(0, 0, 0, 0)";
  const liftLook = (v) => v.above.op === "0" && v.below.op === "0" && v.edge.op === "1" && v.edge.rad === "10px" &&
    v.edge.pad === "2px" && /gradient/.test(v.edge.img) && v.fill === "rgba(0, 0, 0, 0)" && v.rowRad === "10px";
  let lineSeen = {};
  if (lineRows) {
    await page.mouse.move(5, 5);
    await page.waitForTimeout(400);
    lineSeen.rest = await lineLook();
    await page.hover('[data-line-test="2"] :is(.combo, .tog, .btn, .txtbox, .swatch, input, button, select)');
    await page.waitForTimeout(400);
    lineSeen.hover = await lineLook();
    await page.mouse.move(5, 5);
    await page.waitForTimeout(400);
    lineSeen.left = await lineLook();
    await page.evaluate(() => document.querySelector('[data-line-test="1"] :is(.combo, .tog, .btn, .txtbox, .swatch, input, button, select)').focus());
    await page.keyboard.press("Tab");
    await page.waitForTimeout(400);
    lineSeen.focus = await lineLook();
    await page.evaluate(() => document.activeElement && document.activeElement.blur());
    await page.waitForTimeout(400);
    lineSeen.blur = await lineLook();
  }
  results["settings lines"] = JSON.stringify(lineSeen);
  check("settings row lines are straight 1px lines inset 12px", lineRows && restLook(lineSeen.rest), JSON.stringify(lineSeen.rest));
  check("a hovered settings row swaps its two lines for its rounded edge", lineRows && liftLook(lineSeen.hover) && restLook(lineSeen.left), JSON.stringify([lineSeen.hover, lineSeen.left]));
  check("a keyboard-focused settings row does the same", lineRows && lineSeen.focus.focus && liftLook(lineSeen.focus) && restLook(lineSeen.blur), JSON.stringify([lineSeen.focus, lineSeen.blur]));

  // The selected colour swatch: Blue to mauve at first, the picked one after,
  // the same through hover and keyboard focus, none for a custom colour, and
  // Blue to mauve alone again after Reset colours. The accent and the saved
  // value follow.
  const colourLook = () => page.evaluate(() => {
    const MARK = "rgb(30, 30, 46) 0px 0px 0px 2px, rgb(88, 91, 112) 0px 0px 0px 4px";
    const sw = [...document.querySelectorAll(".settings-section .swatch")];
    const saved = window.__POSTED.filter((m) => m.cmd === "settings.set" && m.args.key === "appearance.colors").pop();
    const rootStyle = getComputedStyle(document.documentElement);
    const act = document.activeElement;
    return {
      on: sw.filter((x) => x.classList.contains("on")).map((x) => x.dataset.preset),
      marked: sw.filter((x) => getComputedStyle(x).boxShadow !== "none").map((x) => x.dataset.preset),
      exact: sw.filter((x) => x.classList.contains("on")).every((x) => getComputedStyle(x).boxShadow === MARK),
      accent: rootStyle.getPropertyValue("--blue").trim().toUpperCase(),
      end: rootStyle.getPropertyValue("--mauve").trim().toUpperCase(),
      saved: saved ? saved.args.value : null,
      focused: act && act.classList.contains("swatch") ? act.dataset.preset : null,
    };
  });
  const colours = {};
  colours.start = await colourLook();
  await page.click('.settings-section .swatch[data-preset="peach"]');
  await page.waitForTimeout(200);
  colours.picked = await colourLook();
  await page.hover('.settings-section .swatch[data-preset="teal"]');
  await page.waitForTimeout(200);
  colours.hover = await colourLook();
  await page.mouse.move(5, 5);
  await page.evaluate(() => document.querySelector('.settings-section .swatch[data-preset="teal"]').focus());
  await page.keyboard.press("Tab");
  await page.waitForTimeout(200);
  colours.focus = await colourLook();
  await page.evaluate(() => document.activeElement && document.activeElement.blur());
  await page.fill('.settings-section input[aria-label="Gradient start colour"]', "#112233");
  await page.evaluate(() => document.querySelector('.settings-section input[aria-label="Gradient start colour"]').dispatchEvent(new Event("change")));
  await page.waitForTimeout(200);
  colours.custom = await colourLook();
  await page.evaluate(() => [...document.querySelectorAll(".settings-section .btn")].find((b) => b.textContent.trim() === "Reset colours").click());
  await page.waitForTimeout(200);
  colours.reset = await colourLook();
  results["settings colours"] = JSON.stringify(colours);
  const only = (v, id) => v.on.length === 1 && v.on[0] === id && v.marked.length === 1 && v.marked[0] === id && v.exact;
  check("Blue to mauve is the selected swatch at first", only(colours.start, "mocha") && colours.start.accent === "#89B4FA", JSON.stringify(colours.start));
  check("picking Peach to red moves the marker, the accent and the saved value",
    only(colours.picked, "peach") && colours.picked.accent === "#FAB387" && colours.picked.end === "#F38BA8" &&
    !!colours.picked.saved && colours.picked.saved.preset === "peach" && colours.picked.saved.from === "#FAB387" && colours.picked.saved.to === "#F38BA8",
    JSON.stringify(colours.picked));
  check("hover and keyboard focus leave the marker as it was",
    only(colours.hover, "peach") && only(colours.focus, "peach") && colours.focus.focused === "peach", JSON.stringify([colours.hover, colours.focus]));
  check("a custom colour selects no swatch",
    colours.custom.on.length === 0 && colours.custom.marked.length === 0 && colours.custom.accent === "#112233" &&
    !!colours.custom.saved && colours.custom.saved.preset === "custom" && colours.custom.saved.from === "#112233",
    JSON.stringify(colours.custom));
  check("Reset colours brings back Blue to mauve alone",
    only(colours.reset, "mocha") && colours.reset.accent === "#89B4FA" && colours.reset.end === "#CBA6F7" &&
    JSON.stringify(colours.reset.saved) === JSON.stringify({ preset: "mocha", from: "#89B4FA", to: "#CBA6F7", fill: "#181825", glass: 60 }),
    JSON.stringify(colours.reset));

  // One scrolling column of sections with the category list kept beside it;
  // a category jumps to its section; Find narrows, says when nothing matches,
  // and Escape clears it.
  const setLayout = await page.evaluate(() => {
    const nav = document.querySelector(".set-nav"), body = document.querySelector(".set-body");
    const secs = [...document.querySelectorAll(".settings-section")];
    const items = [...nav.querySelectorAll(".set-nav-item")];
    const n = nav.getBoundingClientRect(), b = body.getBoundingClientRect();
    return {
      secs: secs.length, items: items.length,
      targets: items.every((it) => secs.some((x) => x.dataset.cat === it.dataset.cat)),
      sticky: getComputedStyle(nav).position, list: getComputedStyle(nav).flexDirection,
      beside: n.right <= b.left + 1 && n.top < b.bottom,
      cols: new Set(secs.map((x) => Math.round(x.getBoundingClientRect().left))).size,
      ordered: secs.every((x, i) => i === 0 || x.getBoundingClientRect().top >= secs[i - 1].getBoundingClientRect().bottom - 1),
    };
  });
  check("settings is one column of sections with the category list beside it",
    setLayout.secs === 14 && setLayout.items === 14 && setLayout.targets && setLayout.sticky === "sticky" &&
    setLayout.list === "column" && setLayout.beside && setLayout.cols === 1 && setLayout.ordered, JSON.stringify(setLayout));
  await page.click('.set-nav-item[data-cat="library"]');
  await page.waitForTimeout(1000);
  const jump = await page.evaluate(() => {
    const s = document.getElementById("set-library");
    let sc = s.parentElement;
    while (sc && !(/(auto|scroll)/.test(getComputedStyle(sc).overflowY) && sc.scrollHeight > sc.clientHeight)) sc = sc.parentElement;
    const it = document.querySelector('.set-nav-item[data-cat="library"]');
    const nav = document.querySelector(".set-nav").getBoundingClientRect();
    return { top: Math.round(s.getBoundingClientRect().top - (sc ? sc.getBoundingClientRect().top : 0)), scrolled: sc ? Math.round(sc.scrollTop) : 0,
      lit: it.classList.contains("on") && it.getAttribute("aria-current") === "true",
      navShown: nav.top >= -1 && nav.top < window.innerHeight };
  });
  check("a category jumps to its section and stays lit", jump.scrolled > 0 && jump.top >= -2 && jump.top <= 40 && jump.lit && jump.navShown, JSON.stringify(jump));
  const findLook = (q) => page.evaluate((query) => {
    const secs = [...document.querySelectorAll(".settings-section")];
    const shown = secs.filter((x) => !x.classList.contains("is-filtered") && x.offsetParent !== null);
    const strays = [];
    for (const x of shown) {
      const desc = x.querySelector(".desc");
      const whole = (x.dataset.title + " " + (desc ? desc.textContent : "")).toLowerCase().includes(query);
      for (const r of x.querySelectorAll(".srow")) {
        if (r.offsetParent === null || whole) continue;
        const t = (r.querySelector(".slabel") || r).textContent.toLowerCase() + " " + ((r.querySelector(".kbd-keys") || {}).textContent || "").toLowerCase();
        if (!t.includes(query)) strays.push(t.trim().slice(0, 40));
      }
    }
    const empty = document.querySelector(".set-empty");
    return { sections: shown.length, items: [...document.querySelectorAll(".set-nav-item")].filter((b) => b.offsetParent !== null).length,
      strays, empty: !!empty && !empty.hidden && empty.offsetParent !== null, value: document.getElementById("setFind").value };
  }, q);
  await page.fill("#setFind", "tray");
  await page.waitForTimeout(200);
  const found = await findLook("tray");
  check("Find keeps only matching settings and their categories",
    found.sections >= 1 && found.sections < 14 && found.items === found.sections && found.strays.length === 0 && !found.empty, JSON.stringify(found));
  await page.fill("#setFind", "zqxj no such setting");
  await page.waitForTimeout(200);
  const none = await findLook("zqxj no such setting");
  check("Find with no match says so", none.sections === 0 && none.items === 0 && none.empty, JSON.stringify(none));
  await page.focus("#setFind");
  await page.keyboard.press("Escape");
  await page.waitForTimeout(200);
  const cleared = await findLook("");
  check("Escape clears Find and shows every setting again", cleared.value === "" && cleared.sections === 14 && cleared.items === 14 && !cleared.empty, JSON.stringify(cleared));
  await page.evaluate(() => document.activeElement && document.activeElement.blur());
  check("dropdown text never runs under its arrow", setLook.underArrow.length === 0, setLook.underArrow.join(" | "));
  check("no control runs past its box, even a long device name", setLook.spill.length === 0, setLook.spill.join(" | "));
  check("output device names the device, never an id", /^System default \(Desktop Output \(VAIO 1\) \(VB-Audio Matrix VAIO\)\)$/.test(setLook.dev), setLook.dev);
  check("window, tray, loudness and online options are there", ["Start with Windows", "Start hidden", "Close to the tray", "Minimise to the tray",
    "Even out loudness", "Loudness boost", "Soulseek address", "ListenBrainz token", "Equaliser preset"].every((n) => setLook.names.includes(n)));
  check("the ListenBrainz token is never shown", setLook.lbType === "password" && setLook.lbVal === "" && /Saved/.test(setLook.lbHint));
  check("Discord is one switch with no ID box", setLook.dcRow && !setLook.dcBox);
  const hoverLook = async (sel) => {
    const rest = await page.evaluate((q) => getComputedStyle(document.querySelector(q)).backgroundImage, sel);
    await page.hover(sel);
    await page.waitForTimeout(250);
    const hov = await page.evaluate((q) => getComputedStyle(document.querySelector(q)).backgroundImage, sel);
    return { rest, hov };
  };
  const firstLayer = (bg) => bg.split(/,\s*linear-gradient/)[0];
  const ch = await hoverLook(".settings-section .combo");
  const th = await hoverLook(".settings-section .tog:not(.on)");
  results["hover look"] = JSON.stringify([ch, th]);
  check("settings hover turns the edge blue to mauve and keeps the fill",
    [ch, th].every((h) => h.rest !== h.hov && firstLayer(h.rest) === firstLayer(h.hov) && /137, 180, 250/.test(h.hov) && /203, 166, 247/.test(h.hov)), JSON.stringify(ch));
  const rowFill = await page.evaluate(() => { const r = document.querySelector(".settings-section .srow"); return getComputedStyle(r).backgroundColor; });
  check("settings rows have no hover fill", rowFill === "rgba(0, 0, 0, 0)", rowFill);
  await page.mouse.move(5, 5);
  await page.evaluate(() => {
    const t = [...document.querySelectorAll(".settings-section .srow")].find((r) => /Start with Windows/.test(r.textContent));
    t.querySelector(".tog").click();
  });
  await page.waitForTimeout(100);
  check("start with Windows asks the app to set it", await page.evaluate(() =>
    window.__POSTED.some((m) => m.cmd === "app.startup" && m.args.on === true)));
  await page.evaluate(() => {
    const t = [...document.querySelectorAll(".settings-section .srow")].find((r) => /^Equaliser$/.test((r.querySelector(".name") || {}).textContent));
    t.querySelector(".tog").click();
  });
  await page.waitForTimeout(150);
  check("the equaliser bands show in place when turned on", await page.evaluate(() => {
    const b = document.querySelector(".eq-bands");
    return !!b && !b.hidden && b.querySelectorAll("input").length === 10 && window.__POSTED.some((m) => m.cmd === "eq.set" && m.args.enabled === true);
  }));
  await page.screenshot({ path: REPORTS + "ui-settings-eq.png" });
  check("equaliser preset shows the saved one", await page.evaluate(() => {
    const r = [...document.querySelectorAll(".settings-section .srow")].find((x) => /Equaliser preset/.test(x.textContent));
    return !!r && r.querySelector(".combo").textContent.trim() === "Flat";
  }));
  check("text box hints fit their box", await page.evaluate(() => [...document.querySelectorAll(".settings-section .txtbox")].every((b) => {
    if (!b.placeholder || b.value) return true;
    const c = document.createElement("canvas").getContext("2d"); const cs = getComputedStyle(b);
    c.font = cs.fontSize + " " + cs.fontFamily;
    return c.measureText(b.placeholder).width <= b.clientWidth - parseFloat(cs.paddingLeft) - parseFloat(cs.paddingRight) + 1;
  })));
  await page.evaluate(() => { const x = [...document.querySelectorAll(".settings-section")]; x[x.length - 1].scrollIntoView({ block: "end" }); });
  await page.waitForTimeout(200);
  await page.screenshot({ path: REPORTS + "ui-settings-lower.png" });
  await page.setViewportSize({ width: 420, height: 800 });
  await page.waitForTimeout(400);
  const setNarrow = await page.evaluate(() => {
    const secs = [...document.querySelectorAll(".settings-section")];
    const over = [];
    for (const sx of secs) {
      const sr = sx.getBoundingClientRect();
      for (const c of sx.querySelectorAll(".srow > :last-child, .eq-band")) {
        const r = c.getBoundingClientRect();
        if (r.width && (r.right > sr.right + 0.5 || r.left < sr.left - 0.5)) over.push(c.className || c.tagName);
      }
    }
    const lefts = new Set(secs.map((x) => Math.round(x.getBoundingClientRect().left)));
    const nav = document.querySelector(".set-nav");
    const firstShown = secs.find((x) => x.offsetParent !== null);
    // Judge the chip row where the page starts: scrolled down, the sticky
    // row rightly sits over the sections.
    let sc = firstShown.parentElement;
    while (sc && !(/(auto|scroll)/.test(getComputedStyle(sc).overflowY) && sc.scrollHeight > sc.clientHeight)) sc = sc.parentElement;
    // Scrolled down to the last section, the chip row stays pinned in view.
    const scTop = sc ? sc.getBoundingClientRect().top : 0;
    const pinnedNav = nav.getBoundingClientRect();
    const pinned = { scrolled: sc ? Math.round(sc.scrollTop) : 0, top: Math.round(pinnedNav.top - scTop) };
    if (sc) sc.scrollTo({ top: 0, behavior: "instant" });
    const under = [...document.querySelectorAll(".settings-section .srow")].filter((r) => r.offsetParent !== null).filter((r) => {
      const l = r.querySelector(".slabel"), c = r.lastElementChild;
      return l && c && c !== l && c.getBoundingClientRect().height > 0 && c.getBoundingClientRect().top < l.getBoundingClientRect().bottom - 1;
    }).map((r) => (r.querySelector(".name") || r).textContent);
    return { over, cols: lefts.size, wide: document.documentElement.scrollWidth > window.innerWidth + 1,
      chips: getComputedStyle(nav).flexDirection === "row" && nav.getBoundingClientRect().bottom <= firstShown.getBoundingClientRect().top + 1,
      under, items: nav.querySelectorAll(".set-nav-item").length, pinned };
  });
  await page.screenshot({ path: REPORTS + "ui-settings-narrow.png", fullPage: false });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(300);
  check("settings fit a phone width", setNarrow.cols === 1 && setNarrow.over.length === 0 && !setNarrow.wide, JSON.stringify(setNarrow));
  check("narrow settings put category chips above one column, controls under labels",
    setNarrow.chips && setNarrow.items === 14 && setNarrow.under.length === 0, JSON.stringify(setNarrow));
  check("narrow category chips stay pinned while the settings scroll",
    setNarrow.pinned.scrolled > 0 && setNarrow.pinned.top >= -1 && setNarrow.pinned.top <= 24, JSON.stringify(setNarrow.pinned));
  const layoutAt = async (w) => {
    await page.setViewportSize({ width: w, height: 800 });
    await page.waitForTimeout(250);
    return page.evaluate(() => getComputedStyle(document.querySelector(".set-layout")).display);
  };
  const at721 = await layoutAt(721), at720 = await layoutAt(720);
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(300);
  check("the narrow settings layout starts at 720px", at721 === "grid" && at720 === "block", at721 + " / " + at720);

  // context menu posts popup.open and popup.picked runs the action
  await page.evaluate(() => { nav("songs"); });
  await page.waitForTimeout(300);
  await page.evaluate(() => {
    window.__PICKED = false;
    showMenu([{ label: "Play now", ic: "play", fn: () => { window.__PICKED = true; } }], 300, 200);
  });
  await page.waitForTimeout(200);
  const opened = await page.evaluate(() => {
    const opens = window.__POSTED.filter((m) => m.cmd === "popup.open");
    return opens.length ? opens[opens.length - 1].args : null;
  });
  check("showMenu posts popup.open", !!opened && opened.kind === "menu" && opened.placement === "point");
  check("popup.open carries a token", !!opened && !!opened.token);
  const tok = opened && opened.token;
  await page.evaluate((t) => window.__smp.event("popup.picked", { token: t, id: "m0" }), tok);
  await page.waitForTimeout(100);
  check("popup.picked runs the item action", await page.evaluate(() => window.__PICKED === true));

  // combo pick list opens as a pop-up list
  await page.evaluate(() => nav("settings"));
  await page.waitForTimeout(300);
  await page.evaluate(() => document.querySelector(".combo").click());
  await page.waitForTimeout(200);
  check("combo opens a pop-up list", await page.evaluate(() => {
    const opens = window.__POSTED.filter((m) => m.cmd === "popup.open");
    return opens.length && opens[opens.length - 1].args.kind === "list";
  }));

  // dialog values come back into the action
  await page.evaluate(() => newPlaylistDialog());
  await page.waitForTimeout(200);
  await page.evaluate(() => {
    const opens = window.__POSTED.filter((m) => m.cmd === "popup.open");
    window.__smp.event("popup.picked", { token: opens[opens.length - 1].args.token, id: "a1", values: { name: "Test list" } });
  });
  await page.waitForTimeout(200);
  check("dialog values reach the action", await page.evaluate(() =>
    window.__POSTED.some((m) => m.cmd === "playlists.create" && m.args.name === "Test list")));

  // Corner sweep: on every page, nothing with its own fill or edge sits in a rounded
  // corner with a smaller (or no) curve while the rounded parent does not clip it.
await page.evaluate(() => { window.__cornerProbe = (root) => {
    const out = [];
    const painted = (cs) =>
      (cs.backgroundColor && !/rgba\(0, 0, 0, 0\)|transparent/.test(cs.backgroundColor)) ||
      cs.backgroundImage !== "none" || parseFloat(cs.borderTopWidth) > 0 ||
      /inset/.test(cs.boxShadow);
    const name = (n) => n.tagName.toLowerCase() + (n.id ? "#" + n.id : "") +
      (n.className && typeof n.className === "string" ? "." + n.className.trim().split(/\s+/).join(".") : "");
    const corners = [["Top", "Left"], ["Top", "Right"], ["Bottom", "Left"], ["Bottom", "Right"]];
    for (const e of root.querySelectorAll("*")) {
      const ecs = getComputedStyle(e);
      if (ecs.display === "none" || ecs.visibility === "hidden") continue;
      if (ecs.overflow !== "visible" && ecs.overflowX !== "visible") continue;
      const er = e.getBoundingClientRect();
      if (er.width < 8 || er.height < 8) continue;
      for (const [v, h] of corners) {
        const R = parseFloat(ecs["border" + v + h + "Radius"]);
        if (!(R > 3)) continue;
        const cx = h === "Left" ? er.left : er.right, cy = v === "Top" ? er.top : er.bottom;
        for (const d of e.querySelectorAll("*")) {
          const dcs = getComputedStyle(d);
          if (dcs.display === "none" || dcs.visibility === "hidden" || dcs.opacity === "0" || !painted(dcs)) continue;
          if (dcs.position === "fixed") continue;
          const dr = d.getBoundingClientRect();
          if (dr.width < 4 || dr.height < 4) continue;
          const dx = h === "Left" ? dr.left - cx : cx - dr.right;
          const dy = v === "Top" ? dr.top - cy : cy - dr.bottom;
          if (dx < -0.5 || dy < -0.5 || dx > R / 2 || dy > R / 2) continue;
          const r = parseFloat(dcs["border" + v + h + "Radius"]) || 0;
          const need = R - Math.max(dx, dy) - 1.5;
          if (r < need) out.push(name(e) + " " + v + h + " R" + R + " > " + name(d) + " r" + r);
        }
      }
    }
    return out;
}; });
  check("corner sweep catches a planted square corner", await page.evaluate(() => {
    const box = document.createElement("div");
    box.style.cssText = "position:absolute;left:0;top:0;width:80px;height:40px;border-radius:12px";
    const kid = document.createElement("div");
    kid.style.cssText = "width:20px;height:20px;background:#45475A";
    box.appendChild(kid); document.querySelector("#app").appendChild(box);
    const n = window.__cornerProbe(document.querySelector("#app")).length;
    box.remove(); return n > 0;
  }));
  // Narrow windows: no tab cut off, no two play bar groups touching, play button kept.
  const narrow = {};
  for (const w of [1100, 944, 760]) {
    await page.setViewportSize({ width: w, height: 800 });
    await page.waitForTimeout(400);
    narrow[w] = await page.evaluate(() => {
      const tabs = document.querySelector("#tabs");
      const tr = tabs.getBoundingClientRect();
      const allTabs = [...tabs.querySelectorAll(".tab")].every((t) => {
        const r = t.getBoundingClientRect(); return r.left >= tr.left - 1 && r.right <= tr.right + 1;
      });
      const play = document.querySelector("#playBtn, .controls .iconbtn.big");
      return { tabsFit: tabs.scrollWidth <= tabs.clientWidth + 1 && allTabs, barClear: !barCollides(),
        play: !!play && play.offsetParent !== null, icons: tabs.classList.contains("icons"),
        iconsShow: [...tabs.querySelectorAll(".tab .ic")].every((i) => i.getBoundingClientRect().width >= 12),
        tight: [...document.querySelector("#playbar").classList].filter((c) => c.startsWith("tight")).join("") };
    });
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.waitForTimeout(400);
  results["narrow layout"] = JSON.stringify(narrow);
  check("tabs never cut off when narrow", Object.values(narrow).every((n) => n.tabsFit));
  check("tab icons stay when the words drop", Object.values(narrow).every((n) => n.iconsShow));
  check("play bar groups never touch when narrow", Object.values(narrow).every((n) => n.barClear && n.play));
  check("full width keeps tab words and every extra", await page.evaluate(() =>
    !document.querySelector("#tabs").classList.contains("icons") &&
    ![...document.querySelector("#playbar").classList].some((c) => c.startsWith("tight"))));

  const cornerHits = [];
  for (const pg of ["home", "artists", "genres", "albums", "songs", "likes", "playlists", "folders", "settings"]) {
    await page.evaluate((p) => nav(p), pg);
    await page.waitForTimeout(500);
    const hits = await page.evaluate(() => window.__cornerProbe(document.querySelector("#app")));
    for (const x of hits) cornerHits.push(pg + ": " + x);
  }
  check("no square corner pokes out of a rounded box", cornerHits.length === 0);
  if (cornerHits.length) errors.push("corners: " + [...new Set(cornerHits)].slice(0, 30).join(" | "));
  await page.evaluate(() => nav("home"));

  // ---- pop-up window page (?popup=1) ----
  const p2 = await page.context().newPage();
  watch(p2, "popup");
  await p2.addInitScript(STUB);
  await p2.setViewportSize({ width: 640, height: 480 });
  await p2.goto(URL + "?popup=1", { waitUntil: "load" });
  await p2.waitForTimeout(400);
  const bodyInfo = await p2.evaluate(() => {
    const visible = (sel) => { const n = document.querySelector(sel); return n && getComputedStyle(n).display !== "none"; };
    return {
      mainGone: !visible("#app") && !visible("#npPage") && !visible("#onlinePanel")
        && !visible("#queueDrawer") && !visible("#miniPlayer") && !visible("#toasts"),
      bg: getComputedStyle(document.body).backgroundColor,
      blur: getComputedStyle(document.body).backdropFilter + " / " + getComputedStyle(document.querySelector("#popupLayer")).backdropFilter,
    };
  });
  check("popup page draws only the surface", bodyInfo.mainGone);
  check("popup body stays transparent", bodyInfo.bg === "rgba(0, 0, 0, 0)");
  check("popup page has no backdrop blur", bodyInfo.blur === "none / none");

  // busy dark background behind the surface, plus a stand-in for the native glass tint
  await p2.evaluate(() => {
    document.body.style.background = "repeating-linear-gradient(45deg, #181825 0px, #181825 14px, #1E1E2E 14px, #1E1E2E 28px)";
    const d = document.createElement("div");
    d.style.cssText = "position:fixed;inset:0;z-index:-1;color:rgba(205,214,244,0.6);font:12px monospace;padding:6px;white-space:pre-wrap;overflow:hidden;pointer-events:none";
    d.textContent = Array.from({ length: 30 }, (_, i) => "Busy text behind the pop-up surface, line " + (i + 1) + ", 0123456789").join("\n");
    document.body.appendChild(d);
  });
  // stand-in for the native acrylic: tint plus blur, what Windows renders behind the surface
  await p2.addStyleTag({ content: "#popupLayer .pop-surface { background: rgba(30,30,46,0.86); backdrop-filter: blur(24px) saturate(1.25); }" });

  await p2.evaluate(() => {
    window.__smpPopup.render({
      token: "t1", kind: "menu", placement: "point", anchor: { x: 320, y: 220, w: 0, h: 0 },
      items: [
        { id: "m0", label: "Play now", icon: "play" },
        { id: "m1", label: "Play next", icon: "next" },
        { id: "m2", label: "Add to queue", icon: "queueadd" },
        { id: "m3", sep: true },
        { id: "m4", label: "Add to playlist", icon: "plus", children: [
          { id: "m4.0", label: "Liked", icon: "playlists" },
          { id: "m4.1", label: "Late night drive", icon: "playlists" },
          { id: "m4.2", label: "New playlist", icon: "plus" },
        ] },
        { id: "m5", label: "Love", icon: "heart" },
        { id: "m6", label: "Rate", icon: "star", children: [
          { id: "m6.0", label: "No rating", icon: "star" },
          { id: "m6.1", label: "1 star", icon: "star" },
          { id: "m6.2", label: "2 stars", icon: "star" },
        ] },
        { id: "m7", sep: true },
        { id: "m8", label: "Show in folder", icon: "folders" },
        { id: "m9", label: "Delete", icon: "trash", danger: true },
      ],
    });
    window.__smpPopup.shown();
  });
  await p2.waitForTimeout(250);
  const sized = await p2.evaluate(() => {
    const s = window.__POSTED.filter((m) => m.cmd === "popup.size").pop();
    return s ? s.args : null;
  });
  check("popup.size measured the surface", !!sized && sized.w > 100 && sized.h > 100);

  await p2.screenshot({ path: REPORTS + "ui-popup-menu.png" });
  // a submenu opens in place with a Back row, so there is only ever one edge
  await p2.click(".menu-item:has-text('Add to playlist')");
  await p2.waitForTimeout(250);
  check("submenu opens in place with a Back row", await p2.evaluate(() =>
    document.querySelectorAll("#popupLayer .pop-surface").length === 1
    && !!document.querySelector("#popupLayer .menu-item.menu-back")
    && !!document.querySelector("#popupLayer .menu-item:not(.menu-back)")?.textContent.includes("Liked")));
  await p2.screenshot({ path: REPORTS + "ui-popup-submenu.png" });
  await p2.keyboard.press("Escape");
  await p2.waitForTimeout(150);
  check("Escape goes back from a submenu first", await p2.evaluate(() =>
    !document.querySelector("#popupLayer .menu-item.menu-back") && !!document.querySelector("#popupLayer .menu-item")));
  check("menu rows sit evenly inside the edge", await p2.evaluate(() => {
    return [...document.querySelectorAll("#popupLayer .menu")].every((m) => {
      const s = m.getBoundingClientRect();
      return [...m.querySelectorAll(":scope > .menu-item")].every((i) => {
        const r = i.getBoundingClientRect();
        return Math.abs((r.left - s.left) - (s.right - r.right)) <= 0.5 && r.left - s.left >= 6;
      });
    });
  }));

  // clicking a row posts popup.pick
  await p2.click(".menu > .menu-item:has-text('Play next')");
  await p2.waitForTimeout(150);
  check("click posts popup.pick", await p2.evaluate(() => {
    const picks = window.__POSTED.filter((m) => m.cmd === "popup.pick");
    return picks.length && picks[picks.length - 1].args.id === "m1";
  }));

  // arrow keys and Enter move and pick
  await p2.evaluate(() => {
    window.__smpPopup.render({ token: "t2", kind: "menu", placement: "point", anchor: { x: 100, y: 100, w: 0, h: 0 }, items: [
      { id: "m0", label: "Alpha", icon: "play" },
      { id: "m1", label: "Beta", icon: "next" },
      { id: "m2", label: "Gamma", icon: "queueadd" },
    ] });
    window.__smpPopup.shown();
  });
  await p2.waitForTimeout(150);
  await p2.keyboard.press("ArrowDown");
  await p2.keyboard.press("ArrowDown");
  await p2.keyboard.press("Enter");
  await p2.waitForTimeout(100);
  check("arrow keys and Enter pick", await p2.evaluate(() => {
    const picks = window.__POSTED.filter((m) => m.cmd === "popup.pick");
    return picks.length && picks[picks.length - 1].args.id === "m1";
  }));

  // type-to-find in lists
  await p2.evaluate(() => {
    window.__smpPopup.render({ token: "t3", kind: "list", placement: "below", anchor: { x: 100, y: 100, w: 160, h: 30 }, items: [
      { id: "0", label: "FiraCode Nerd Font", checked: true },
      { id: "1", label: "Segoe UI" },
      { id: "2", label: "Cascadia Code" },
    ] });
    window.__smpPopup.shown();
  });
  await p2.waitForTimeout(150);
  await p2.keyboard.type("seg");
  await p2.keyboard.press("Enter");
  await p2.waitForTimeout(100);
  check("type-to-find picks the match", await p2.evaluate(() => {
    const picks = window.__POSTED.filter((m) => m.cmd === "popup.pick");
    return picks.length && picks[picks.length - 1].args.id === "1";
  }));

  // dialog: sized by its content even in the small warm window
  await p2.setViewportSize({ width: 240, height: 120 });
  await p2.evaluate(() => {
    window.__smpPopup.render({ token: "t4a", kind: "dialog", placement: "center", anchor: { x: 200, y: 200, w: 0, h: 0 }, title: "New playlist",
      body: '<input class="txtbox" type="text" data-name="name" placeholder="Playlist name" required spellcheck="false">',
      items: [{ id: "a0", label: "Cancel" }, { id: "a1", label: "Create", primary: true }] });
  });
  await p2.waitForTimeout(150);
  const dlgSize = await p2.evaluate(() => {
    const s = window.__POSTED.filter((m) => m.cmd === "popup.size").pop();
    return s ? s.args : null;
  });
  check("dialog measures its own size", !!dlgSize && dlgSize.w >= 398 && dlgSize.h >= 100);
  await p2.setViewportSize({ width: dlgSize ? dlgSize.w : 400, height: dlgSize ? dlgSize.h : 160 });
  await p2.evaluate(() => window.__smpPopup.shown());
  await p2.waitForTimeout(250);
  const dlg = await p2.evaluate(() => {
    const box = (sel) => { const n = document.querySelector(sel); if (!n) return null; const r = n.getBoundingClientRect(); return { l: r.left, r: r.right, w: r.width, h: r.height }; };
    const s = box(".pdlg"), h = box(".pdlg h3"), a = box(".dlg-actions .btn"), b = box(".dlg-actions .btn.primary"), i = box('[data-name="name"]');
    return { s, h, a, b, i };
  });
  check("name box shows", !!dlg.i && dlg.i.h >= 24 && dlg.i.w > 300);
  check("dialog title is centred", !!dlg.h && Math.abs((dlg.h.l + dlg.h.r) / 2 - (dlg.s.l + dlg.s.r) / 2) <= 1);
  check("dialog buttons are centred", !!dlg.a && Math.abs((dlg.a.l + dlg.b.r) / 2 - (dlg.s.l + dlg.s.r) / 2) <= 1);
  await p2.screenshot({ path: REPORTS + "ui-new-playlist.png" });
  await p2.setViewportSize({ width: 640, height: 480 });

  // dialog: required input, values back, Escape closes, header drags
  await p2.evaluate(() => {
    window.__smpPopup.render({ token: "t4", kind: "dialog", placement: "center", anchor: { x: 200, y: 200, w: 0, h: 0 }, title: "New playlist",
      body: '<input class="txtbox" type="text" data-name="name" placeholder="Playlist name" required spellcheck="false">',
      items: [{ id: "a0", label: "Cancel" }, { id: "a1", label: "Create", primary: true }] });
    window.__smpPopup.shown();
  });
  await p2.waitForTimeout(150);
  await p2.click(".dlg-actions .btn.primary");
  await p2.waitForTimeout(100);
  check("required input blocks an empty pick", await p2.evaluate(() =>
    !window.__POSTED.some((m) => m.cmd === "popup.pick" && m.args.token === "t4")));
  await p2.fill('[data-name="name"]', "Evening mix");
  await p2.click(".dlg-actions .btn.primary");
  await p2.waitForTimeout(100);
  check("dialog values come back", await p2.evaluate(() => {
    const picks = window.__POSTED.filter((m) => m.cmd === "popup.pick");
    const p = picks[picks.length - 1];
    return p && p.args.values && p.args.values.name === "Evening mix";
  }));
  check("dialog header drag posts startDrag", await p2.evaluate(() => {
    const head = document.querySelector(".dlg-head");
    if (!head) return false;
    head.dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
    return window.__POSTED.some((m) => m.cmd === "window.startDrag");
  }));
  await p2.keyboard.press("Escape");
  await p2.waitForTimeout(100);
  check("Escape posts popup.close", await p2.evaluate(() => window.__POSTED.some((m) => m.cmd === "popup.close")));

  // hide() clears the surface and posts popup.hidden
  await p2.evaluate(() => {
    window.__smpPopup.render({ token: "t5", kind: "menu", placement: "point", anchor: { x: 100, y: 100, w: 0, h: 0 }, items: [{ id: "m0", label: "Only" }] });
    window.__smpPopup.hide();
  });
  await p2.waitForTimeout(300);
  check("hide posts popup.hidden", await p2.evaluate(() => window.__POSTED.some((m) => m.cmd === "popup.hidden")));
  check("surface cleared after hide", await p2.evaluate(() => document.querySelector("#popupLayer").children.length === 0));

  await p2.close();

  // ---- edges hold their fill: nothing pokes past a rounded edge (owner, 2026-12-10) ----
  // 1. a fill under a solid rounded edge must stop at the edge (background-clip
  //    padding-box), or it shows as a fringe round the curve;
  // 2. no filled child or ::before/::after reaches past its parent's edged box;
  // 3. no square filled corner sits outside the parent's inner curve.
  const edgeAudit = () => {
    const out = [];
    const px = (v) => parseFloat(v) || 0;
    const clear = (c) => !c || c === "transparent" || /rgba\([^)]*,\s*0\)$/.test(c);
    const filled = (cs) => cs.backgroundImage !== "none" || !clear(cs.backgroundColor);
    const name = (el, pse) => {
      let n = el.tagName.toLowerCase();
      if (el.id) n += "#" + el.id;
      if (typeof el.className === "string" && el.className.trim()) n += "." + el.className.trim().split(/\s+/).slice(0, 2).join(".");
      return n + (pse || "");
    };
    const edged = (cs) => {
      const bw = px(cs.borderTopWidth);
      if (bw > 0 && cs.borderTopStyle !== "none" && (!clear(cs.borderTopColor) || cs.backgroundImage.includes("gradient"))) return bw;
      const m = /inset 0px 0px 0px (\d+(?:\.\d+)?)px/.exec(cs.boxShadow) || /(\d+(?:\.\d+)?)px inset/.exec(cs.boxShadow);
      return m ? px(m[1]) : 0;
    };
    const inside = (x, y, r, rad) => {
      // is (x, y) inside rect r with corner radius rad?
      if (x < r.left - 0.5 || x > r.right + 0.5 || y < r.top - 0.5 || y > r.bottom + 0.5) return false;
      const cx = x < r.left + rad ? r.left + rad : x > r.right - rad ? r.right - rad : x;
      const cy = y < r.top + rad ? r.top + rad : y > r.bottom - rad ? r.bottom - rad : y;
      return Math.hypot(x - cx, y - cy) <= rad + 0.75;
    };
    for (const el of document.querySelectorAll("body *")) {
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || px(cs.opacity) === 0) continue;
      const r = el.getBoundingClientRect();
      if (r.width < 2 || r.height < 2) continue;
      const bw = edged(cs), rad = px(cs.borderTopLeftRadius);
      if (!bw || !rad) continue;
      const solidBorder = px(cs.borderTopWidth) > 0 && !clear(cs.borderTopColor);
      const clip = cs.backgroundClip.split(",")[0].trim();
      if (solidBorder && filled(cs) && clip === "border-box") out.push("fill runs under the edge: " + name(el));
      if (cs.overflow !== "visible") continue;
      const inner = { left: r.left + bw, top: r.top + bw, right: r.right - bw, bottom: r.bottom - bw };
      const innerRad = Math.max(0, Math.min(rad, r.width / 2, r.height / 2) - bw);
      const kids = [...el.children].map((k) => ({ k, pse: "", cs: getComputedStyle(k), r: k.getBoundingClientRect() }));
      for (const pse of ["::before", "::after"]) {
        const p = getComputedStyle(el, pse);
        if (p.content === "none" || p.position !== "absolute" || p.display === "none") continue;
        const L = px(p.left), T = px(p.top), W = px(p.width), H = px(p.height);
        if (!W || !H || p.left === "auto" || p.top === "auto") continue;
        const ox = r.left + px(cs.borderLeftWidth), oy = r.top + px(cs.borderTopWidth);
        kids.push({ k: el, pse, cs: p, r: { left: ox + L, top: oy + T, right: ox + L + W, bottom: oy + T + H, width: W, height: H } });
      }
      for (const { k, pse, cs: kc, r: kr } of kids) {
        if (!pse && (kc.display === "none" || kc.position === "fixed" || kr.width < 1 || kr.height < 1)) continue;
        if (px(kc.opacity) === 0 && !pse) continue;
        const kidFill = filled(kc) || k.tagName === "IMG" && !pse;
        if (!kidFill) continue;
        // a pseudo that is itself the edge layer (same box as the parent) is fine
        if (pse && Math.abs(kr.left - r.left) < 1 && Math.abs(kr.right - r.right) < 1 && Math.abs(kr.top - r.top) < 1 && Math.abs(kr.bottom - r.bottom) < 1) continue;
        if (kr.left < r.left - 0.5 || kr.top < r.top - 0.5 || kr.right > r.right + 0.5 || kr.bottom > r.bottom + 0.5) {
          out.push("pokes past the edge: " + name(k, pse) + " in " + name(el));
          continue;
        }
        const kRad = Math.min(px(kc.borderTopLeftRadius), kr.width / 2, kr.height / 2);
        const d = kRad * (1 - Math.SQRT1_2);
        const corners = [[kr.left + d, kr.top + d], [kr.right - d, kr.top + d], [kr.left + d, kr.bottom - d], [kr.right - d, kr.bottom - d]];
        if (corners.some(([x, y]) => !inside(x, y, inner, innerRad))) out.push("corner sits on the curve: " + name(k, pse) + " in " + name(el));
      }
    }
    return [...new Set(out)];
  };
  const edgeFindings = {};
  for (const pg of ["home", "songs", "albums", "likes", "settings"]) {
    await page.evaluate((n) => nav(n), pg);
    await page.waitForTimeout(500);
    const f = await page.evaluate(edgeAudit);
    if (f.length) edgeFindings[pg] = f.slice(0, 40);
  }
  results.edgeFindings = edgeFindings;
  check("nothing pokes past a rounded edge", Object.keys(edgeFindings).length === 0);

  // ---- tooltips: no stock Windows tooltip, the styled tip shows instead ----
  await page.evaluate(() => nav("songs"));
  await page.waitForTimeout(400);
  check("no title attribute left anywhere", await page.evaluate(() => document.querySelectorAll("[title]").length === 0));
  const tipBtn = await page.evaluate(() => {
    const b = [...document.querySelectorAll("[data-tip]")].find((e) => { const r = e.getBoundingClientRect(); return r.width > 0 && r.top > 0 && r.top < innerHeight - 40; });
    if (!b) return null;
    b.setAttribute("data-audit-tip", "1");
    return b.dataset.tip;
  });
  if (tipBtn) {
    await page.hover("[data-audit-tip]");
    await page.waitForTimeout(900);
    const tipLook = await page.evaluate(() => {
      const t = document.querySelector(".tip");
      if (!t || t.hidden) return null;
      const cs = getComputedStyle(t), r = t.getBoundingClientRect();
      return { text: t.textContent, edge: cs.borderTopWidth + " " + cs.borderTopColor, fill: cs.backgroundColor, clip: cs.backgroundClip,
        rad: cs.borderTopLeftRadius, h: r.height, inView: r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight };
    });
    results.tipLook = tipLook;
    check("styled tip shows on hover", !!tipLook && tipLook.text === tipBtn);
    check("tip has the house edge and opaque fill", !!tipLook && tipLook.edge === "2px rgb(69, 71, 90)" && tipLook.fill === "rgb(30, 30, 46)" && tipLook.clip === "padding-box" && tipLook.inView);
    const tb = await page.evaluate(() => { const r = document.querySelector(".tip").getBoundingClientRect(); return { x: r.left - 12, y: r.top - 12, width: r.width + 24, height: r.height + 24 }; });
    await page.screenshot({ path: REPORTS + "ui-tooltip.png", clip: tb });
    await page.mouse.move(2, 2);
    await page.waitForTimeout(400);
    check("tip goes away when the pointer leaves", await page.evaluate(() => { const t = document.querySelector(".tip"); return !t || t.hidden; }));
  } else check("styled tip shows on hover", false);

  // ---- toggle knob: 2px clear on every side, off and on ----
  await page.evaluate(() => nav("settings"));
  await page.waitForTimeout(500);
  const knob = await page.evaluate(() => {
    const t = document.querySelector(".settings-section .tog");
    if (!t) return null;
    const still = document.createElement("style");
    still.textContent = ".tog::after { transition: none !important; }";
    document.head.appendChild(still);
    const res = {}, was = t.classList.contains("on");
    for (const on of [false, true]) {
      t.classList.toggle("on", on);
      t.style.transition = "none";
      const kp = getComputedStyle(t, "::after");
      const cs = getComputedStyle(t);
      const bw = parseFloat(cs.borderTopWidth);
      const iw = t.clientWidth, ih = t.clientHeight;
      const W = parseFloat(kp.width), H = parseFloat(kp.height), L = parseFloat(kp.left), T = parseFloat(kp.top);
      const m = /matrix\(([^)]+)\)/.exec(kp.transform);
      const tx = m ? parseFloat(m[1].split(",")[4]) : 0;
      res[on ? "on" : "off"] = { left: L + tx, right: iw - (L + tx + W), top: T, bottom: ih - (T + H) };
    }
    t.classList.toggle("on", was);
    still.remove();
    t.style.transition = "";
    return res;
  });
  results.knob = knob;
  check("toggle knob is centred with an even gap", !!knob && ["on", "off"].every((k) => {
    const g = knob[k];
    return Math.abs(g.top - g.bottom) < 0.5 && g.top >= 1.5 && (k === "off" ? Math.abs(g.left - g.top) < 0.5 : Math.abs(g.right - g.top) < 0.5);
  }));

  // ---- toast window pages (?toast=1&slot=N): a song toast leads with its edged cover ----
  // Each toast has its own glass window (one page per slot); a new add replaces that page's
  // toast in place. The app keeps one window per toast key, so Likes and the newest rating
  // are two windows: slot 0 gets the Likes toast, slot 1 both ratings.
  const toastPage = async (slot) => {
    const tp = await page.context().newPage();
    watch(tp, "toast" + slot);
    await tp.route("http://localhost:9/art/**", (route) => route.fulfill({ status: 200, contentType: "image/svg+xml",
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="60" height="60"><rect width="60" height="60" fill="#89b4fa"/></svg>' }));
    await tp.addInitScript(STUB);
    await tp.setViewportSize({ width: 420, height: 260 });
    await tp.goto(URL + "?toast=1&slot=" + slot, { waitUntil: "load" });
    await tp.waitForTimeout(300);
    return tp;
  };
  const toastAdd = (tp, adds) => tp.evaluate((adds) => {
    document.documentElement.style.background = "#1E1E2E";
    window.__smpToast.shown && window.__smpToast.shown();
    adds.forEach((a) => window.__smpToast.add(Object.assign({ kind: "ok", title: "Little Talks", art: "art1", motion: { on: false } }, a)));
  }, adds);
  const toastRead = (tp) => tp.evaluate(() => {
    const ts = [...document.querySelectorAll("#toasts .toast")];
    const img = document.querySelector("#toasts .toast .toast-art");
    const cs = img && getComputedStyle(img);
    return { n: ts.length, texts: ts.map((t) => t.querySelector("p").textContent), edge: cs ? cs.borderTopWidth + " " + cs.borderTopColor : "",
      loaded: !!(img && img.complete && img.naturalWidth) };
  });
  const p3 = await toastPage(0);
  const p4 = await toastPage(1);
  await toastAdd(p3, [{ text: "Added to Likes", ic: "heart", key: "love:t1" }]);
  await toastAdd(p4, [{ text: "Rated 4 stars", ic: "star", key: "rate:t1" }, { text: "Rated 5 stars", ic: "star", key: "rate:t1" }]);
  await p3.waitForTimeout(400);
  const tl = await toastRead(p3);
  const tr = await toastRead(p4);
  check("song toast shows the cover with a 2px edge", tl.loaded && tl.edge === "2px rgb(69, 71, 90)");
  check("a newer rating toast replaces the older one in its window", tr.n === 1 && tr.texts.join("|") === "Rated 5 stars");
  check("the Likes toast keeps its own window", tl.n === 1 && tl.texts.join("|") === "Added to Likes");
  await p3.screenshot({ path: REPORTS + "ui-toasts.png" });
  await p4.screenshot({ path: REPORTS + "ui-toasts-rating.png" });
  await p3.close();
  await p4.close();
  return JSON.stringify({ results, consoleErrors: errors }, null, 2);
}
