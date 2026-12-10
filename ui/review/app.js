/* rift-recorder review window (round 3). Vanilla JS, no build step.
   Real mode (served by rift-review.exe at /<token>/review/, or ?api=1): reads the HTTP API in ui/API.md and builds the
   view model in model.js from the raw League-client JSON. Demo mode (?state=..., ../demo/data/demo.js): the named
   design states for screenshots. */
(function () {
  "use strict";
  const params = new URLSearchParams(location.search);
  const REAL = !params.has("state") && (/\/[0-9a-f]{32}\/review\//i.test(location.pathname) || params.get("api") === "1");
  const P = "../";                          // demo paths are relative to ui/
  const asset = p => !p ? "" : /^(https?:|data:|blob:|\.\.\/|\/)/.test(p) ? p : P + p;
  const $ = (s, r) => (r || document).querySelector(s);
  const h = (tag, cls, html) => { const e = document.createElement(tag); if (cls) e.className = cls; if (html != null) e.innerHTML = html; return e; };
  const esc = s => String(s == null ? "" : s).replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
  const enc = encodeURIComponent;
  // B23: rows are reachable by keyboard: Tab to them, Enter does what a click does; Space too, except in the review view,
  // where Space is always play / pause (Jason 2026-12-06: a clicked kill marker kept focus and Space replayed the jump)
  const kbRow = (el, fn) => { el.tabIndex = 0; el.setAttribute("role", "button"); el.addEventListener("keydown", ev => { if (ev.target === el && (ev.key === "Enter" || (ev.key === " " && S.view !== "review"))) { ev.preventDefault(); ev.stopPropagation(); (fn || (() => el.click()))(); } }); return el; };
  // B22: no browser context menu on the chrome (fields keep theirs for copy / paste)
  document.addEventListener("contextmenu", e => { if (!e.target.closest("input, textarea")) e.preventDefault(); });
  // a picture fades in only the first time it arrives; re-drawn rows (every library click rebuilds them) show it at once
  const SEEN_IMG = new Set();
  const IMG = (src, attrs) => { const u = asset(src); return `<img src="${esc(u)}" alt="" ${SEEN_IMG.has(u) ? "data-c " : ""}${attrs || ""} onerror="this.style.visibility='hidden'">`; };

  /* ---------- the API (real mode; all paths relative to /<token>/review/) ---------- */
  const API = {
    async call(method, path, body) {
      const r = await fetch("../api/" + path, { method, headers: body ? { "Content-Type": "application/json" } : {}, body: body ? JSON.stringify(body) : undefined });
      let j = null; try { j = await r.json(); } catch (e) { /* empty body */ }
      if (!r.ok) { const err = new Error((j && j.error) || "HTTP " + r.status); err.status = r.status; if (j && j.field) err.field = j.field; throw err; }
      return j;
    },
    get(path) { return this.call("GET", path); },
  };

  /* ---------- named demo states (?state=...) ---------- */
  const STATES = {
    "library": { view: "library" },
    "library-kept": { view: "library", sel: 0, keep: true },
    "library-mode": { view: "library", mode: "solo" },
    "review": {},
    "review-fighting": { tab: "fight" },
    "review-economy": { tab: "econ" },
    "review-scoreboard": { tab: "board" },
    "review-audio": { audio: ["Game", "Discord"] },
    "empty": { view: "library", empty: true },
    "recording": { view: "library", recording: true },
    "review-rail": { rail: true },
    "review-fullscreen": { fs: true },
    "review-fullscreen-timeline": { fs: true, fsTl: true },
    "settings": { view: "settings" },
    "settings-review": { view: "settings", section: "review" },
    "settings-video": { view: "settings", section: "video", adv: true },
    // recorder menu (2026-12-08, Jason: "enable and disable the recorder ... for both games separately ... a whole menu").
    // rec = the mocked GET /api/recorder state; fnf = fortniteFound; set = settings overrides
    "recorder-menu": { view: "library", menu: true, rec: "idle" },
    "recorder-menu-off": { view: "library", menu: true, rec: "idle", set: { "recording.enabled": false } },
    "recorder-menu-recording-league": { view: "library", menu: true, rec: "recording-league" },
    "recorder-menu-recording-fortnite": { view: "library", menu: true, rec: "recording-fortnite", fn: true },
    "recorder-menu-finishing": { view: "library", menu: true, rec: "finishing" },
    "recorder-menu-notrunning": { view: "library", menu: true, rec: "notrunning" },
    "recorder-menu-league-off": { view: "library", menu: true, rec: "idle", fnf: false, set: { "recording.games.league": false } },
    "recorder-menu-review": { menu: true, rec: "recording-league" },
    "library-mixed": { view: "library", fn: true },
    "library-fortnite": { view: "library", fn: true, game: "fortnite", sel: 0 },
    "review-fortnite": { fn: true, open: "fn" },
    "settings-pointer": { view: "settings", section: "recording" },
    // updates (contract "Auto-update"): the green arrow only when there is something to do
    "update-none": { view: "library", upd: "none" },
    "update-ready-manual": { view: "library", upd: "ready-manual", set: { "updates.auto": false } },
    "update-restart": { view: "library", upd: "restart" },
    "update-applied-toast": { view: "library", upd: "applied", updSeq: Date.now() },
    "update-whatsnew": { view: "library", upd: "applied", updSeq: Date.now(), whatsnew: true },
    "settings-updates": { view: "settings", section: "updates", upd: "ready-manual", set: { "updates.auto": false } },
    // feedback box (contract "Feedback box")
    "feedback-open": { view: "library", fbOpen: { kind: "bug", text: "The Fortnite match from last night has no audio on the Discord track, the other three tracks are fine.", name: "Lukas", diag: true, peek: true, state: "" } },
    "feedback-sent": { view: "library", fbOpen: { kind: "suggestion", text: "Could the library show my Fortnite placement?", name: "", diag: false, peek: false, state: "" }, fb: "ok" },
    // clips (2026-12-09): clip mode on the demo game's 17:59 kill, from C at the playhead, Fortnite, full screen, saved; the Clips view
    "review-clip": { clip: "kill" },
    "review-clip-key": { clip: "key" },
    "review-clip-fullscreen": { fs: true, clip: "kill" },
    "review-clip-fortnite": { fn: true, open: "fn", clip: "kill" },
    "review-clip-saved": { clip: "kill", save: true },
    "review-clip-pop": { pop: true },
    "clips": { view: "clips" },
    "clips-empty": { view: "clips", clips: "empty" },
    "clips-delete": { view: "clips", del: true },
    "feedback-failed": { view: "library", fbOpen: { kind: "bug", text: "Review window freezes when I scrub fast in full screen.", name: "", diag: true, peek: false, state: "" }, fb: "failed" },
  };
  // UI preferences that survive a reload (localStorage is per origin: the exe's port changes per run, so not across restarts)
  const PREF = (() => { try { return JSON.parse(localStorage.getItem("rr.ui") || "{}"); } catch (e) { return {}; } })();
  const pref = (k, v) => { PREF[k] = v; try { localStorage.setItem("rr.ui", JSON.stringify(PREF)); } catch (e) { /* storage off */ } };
  // (the in-game mark key and its marks are gone, 2026-12-09: clips are made from the recording after the game; old sidecars
  // still carry "marks" and /api/game still returns them, the UI ignores them)
  const ST = REAL ? {} : (STATES[params.get("state")] || STATES.review);
  const S = {
    view: REAL ? "library" : ST.view || "review",
    t: 0,                                   // video seconds
    tab: ST.tab || "glance",
    audio: new Set(ST.audio || ["Mix"]),
    speed: 1, playing: false, hoverGs: null,
    selId: null, openId: null, fChamp: "", fKept: false,
    mode: REAL ? PREF.mode || "all" : ST.mode || "all", stick: null,   // the library's queue tab (wave 3); stick = a row kept in view after its queue became known
    recording: !!ST.recording, recorder: "idle", version: "",
    game: REAL ? PREF.game || "all" : ST.game || "all",   // the library's game filter (All / League / Fortnite), only shown with Fortnite games
    notes: [], editing: null,
    vol: 0.8, muted: false, max: false,
    libLoading: REAL, libError: null,
    // fix wave 2: library rail collapsed to icons by default (more width for the video), full screen, its timeline toggle
    railMin: REAL ? true : !ST.rail,          // the expanded list is a passing overlay now (feel4 #4): always starts collapsed
    fs: false, fsTl: REAL ? !!PREF.fsTl : !!ST.fsTl, resume: false,
  };

  /* ---------- formatting ---------- */
  const mmss = s => { s = Math.max(0, Math.floor(s)); return String(Math.floor(s / 60)).padStart(2, "0") + ":" + String(s % 60).padStart(2, "0"); };
  const m_ss = s => { s = Math.max(0, Math.floor(s)); return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0"); };
  const gsOf = t => t - OFF;
  const signed = (v, d = 0) => (v > 0 ? "+" : v < 0 ? "−" : "±") + Math.abs(v).toLocaleString("en-US", { maximumFractionDigits: d, minimumFractionDigits: d });
  const k1 = v => Math.abs(v) >= 1000 ? (v / 1000).toFixed(1) + "k" : String(v);
  const sk = v => (v > 0 ? "+" : v < 0 ? "−" : "±") + k1(Math.abs(v));
  const cls = v => v > 0 ? "good" : v < 0 ? "bad" : "neu";
  const pct = gs => (Math.max(0, Math.min(DUR, gs)) / DUR * 100) + "%";
  const MON = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  // dates come from sidecars and file names: parse defensively and return HTML-escaped text (code review, wave 1)
  const ymdOf = d => { const m = String(d || "").match(/^(\d{4})-(\d{2})-(\d{2})(?:[ T](\S+))?/); return m && MON[+m[2] - 1] ? m : null; };
  const dateShort = d => { const m = ymdOf(d); return esc(m ? MON[+m[2] - 1] + " " + (+m[3]) + (m[4] ? " · " + m[4] : "") : d || "?"); };
  const dayKey = d => { const m = ymdOf(d); return esc(m ? MON[+m[2] - 1] + " " + (+m[3]) : d || "?"); };
  const weekday = d => { const m = ymdOf(d); return m ? ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][new Date(`${m[1]}-${m[2]}-${m[3]}T12:00:00`).getDay()] : ""; };
  const timeOf = d => { const m = ymdOf(d); return esc(m && m[4] ? m[4] : ""); };
  const lenTxt = s => s ? mmss(s) : "--:--";

  /* ---------- glyphs. Event icons follow b-hextech (crossed swords, skull, assist ring, monster shapes) ---------- */
  const EG = {
    kill: c => `<path d="M3 3l10 10M13 3 3 13" stroke="${c}" stroke-width="2.2" stroke-linecap="square"/><path d="M2 10.5 5.5 14M14 10.5 10.5 14" stroke="${c}" stroke-width="1.6"/>`,
    death: c => `<path d="M8 1.8a5.6 5.6 0 0 0-5.6 5.6c0 2 1 3.3 2.3 4V14.2h6.6v-2.8c1.3-.7 2.3-2 2.3-4A5.6 5.6 0 0 0 8 1.8z" fill="${c}"/><circle cx="5.8" cy="7.6" r="1.4" fill="#0D0B13"/><circle cx="10.2" cy="7.6" r="1.4" fill="#0D0B13"/><path d="M7 14.2v-2M9 14.2v-2" stroke="#0D0B13" stroke-width="1"/>`,
    assist: c => `<circle cx="8" cy="8" r="4.6" fill="none" stroke="${c}" stroke-width="1.8"/><path d="M8 5.6v4.8M5.6 8h4.8" stroke="${c}" stroke-width="1.6"/>`,
    DRAGON: c => `<path d="M8 1.5 10.3 6l4.4-1-2.6 4.2L13 14l-5-2.6L3 14l.9-4.8L1.3 5l4.4 1z" fill="${c}"/>`,
    HORDE: c => `<circle cx="4.2" cy="10" r="2.6" fill="${c}"/><circle cx="11.8" cy="10" r="2.6" fill="${c}"/><circle cx="8" cy="5" r="2.6" fill="${c}"/>`,
    RIFTHERALD: c => `<path d="M1.5 8Q8 1.5 14.5 8 8 14.5 1.5 8z" fill="${c}"/><circle cx="8" cy="8" r="2.2" fill="#0D0B13"/>`,
    BARON_NASHOR: c => `<path d="M8 1.2 14.2 4.8v6.4L8 14.8l-6.2-3.6V4.8z" fill="${c}"/><path d="M5 6l3 5 3-5" fill="none" stroke="#0D0B13" stroke-width="1.6"/>`,
    ATAKHAN: c => `<path d="M8 1.5 14.5 8 8 14.5 1.5 8z" fill="${c}"/><path d="M5.5 8h5" stroke="#0D0B13" stroke-width="1.6"/>`,
    building: c => `<path d="M5 14.5V6.5H3.8V2.5h2.1v1.6h1.1V2.5h2v1.6h1.1V2.5h2.1v4H11v8z" fill="${c}"/>`,
    inhib: c => `<circle cx="8" cy="8" r="5.4" fill="none" stroke="${c}" stroke-width="2.2"/><circle cx="8" cy="8" r="1.8" fill="${c}"/>`,
    note: c => `<path d="M8 1.8 14.2 8 8 14.2 1.8 8z" fill="${c}"/>`,
    mark: c => `<path d="M8 2.6 13.4 8 8 13.4 2.6 8z" fill="#0D0B13" stroke="${c}" stroke-width="1.8"/>`,
    check: c => `<path d="M3 8.5 6.5 12 13 4.5" fill="none" stroke="${c}" stroke-width="2.2"/>`,
    star: c => `<path d="M8 1.6l1.9 4.1 4.5.5-3.4 3 1 4.4L8 11.3l-4 2.3 1-4.4-3.4-3 4.5-.5z" fill="${c}"/>`,
    speaker: c => `<path d="M2 6h2.6L8 3v10L4.6 10H2z" fill="${c}"/><path d="M10.4 5.4a3.6 3.6 0 0 1 0 5.2M12.3 3.6a6 6 0 0 1 0 8.8" fill="none" stroke="${c}" stroke-width="1.3"/>`,
    edit: c => `<path d="M3 13l.6-2.8L10.8 3l2.2 2.2-7.2 7.2z" fill="none" stroke="${c}" stroke-width="1.4"/>`,
    del: c => `<path d="M4 4l8 8M12 4l-8 8" stroke="${c}" stroke-width="1.6"/>`,
    bug: c => `<ellipse cx="8" cy="9.4" rx="3.6" ry="4.4" fill="none" stroke="${c}" stroke-width="1.5"/><path d="M5.6 5.6 4 3.6M10.4 5.6 12 3.6M4.4 9H1.8M14.2 9h-2.6M4.8 12.4 2.8 14M11.2 12.4l2 1.6M8 6v7.4" stroke="${c}" stroke-width="1.3"/>`,
    idea: c => `<path d="M8 1.8a4.6 4.6 0 0 0-2.6 8.4c.5.4.8 1 .8 1.6v.6h3.6v-.6c0-.6.3-1.2.8-1.6A4.6 4.6 0 0 0 8 1.8z" fill="none" stroke="${c}" stroke-width="1.4"/><path d="M6.2 14.2h3.6" stroke="${c}" stroke-width="1.4"/>`,
    // Fortnite: a knock (he downed someone) / knocked (he was downed): a chevron pointing down, quieter than a kill or death
    knock: c => `<path d="M3.2 5.2 8 10l4.8-4.8" fill="none" stroke="${c}" stroke-width="2.4" stroke-linecap="square"/>`,
    knocked: c => `<path d="M3.2 5.2 8 10l4.8-4.8" fill="none" stroke="${c}" stroke-width="2.4" stroke-linecap="square"/>`,
  };
  // game glyphs, drawn here (no publisher logos): League = a sword, Fortnite = a glider / parachute drop
  const GG = {
    league: c => `<path d="M8 .8 9.5 3v7.2h-3V3z" fill="${c}"/><path d="M3.8 10.2h8.4v1.5H3.8z" fill="${c}"/><path d="M7.2 11.7h1.6v2.4H7.2z" fill="${c}"/><circle cx="8" cy="14.6" r="1.1" fill="${c}"/>`,
    fortnite: c => `<path d="M1.6 7.4C2.2 3.8 4.8 1.6 8 1.6s5.8 2.2 6.4 5.8c-.9-.8-2-.8-2.9 0-.9-.8-2.1-.8-3 0h-1c-.9-.8-2.1-.8-3 0-.9-.8-2-.8-2.9 0z" fill="${c}"/><path d="M2 7.6 6.9 12.4M14 7.6 9.1 12.4M6 7.4l1.3 5M10 7.4l-1.3 5" stroke="${c}" stroke-width=".9"/><rect x="6.5" y="12.2" width="3" height="2.6" rx=".4" fill="${c}"/>`,
  };
  const gg = (game, c, size = 16) => `<svg viewBox="0 0 16 16" width="${size}" height="${size}" aria-hidden="true">${GG[game](c)}</svg>`;
  const isFn = g => !!g && g.game === "fortnite";
  const ic = (kind, c, size = 16) => `<svg viewBox="0 0 16 16" width="${size}" height="${size}">${(EG[kind] || EG.note)(c)}</svg>`;
  const COL = { good: "#4CC38A", bad: "#E8566C", neu: "#8D879B", ours: "#7393E6", theirs: "#D7677A", mark: "#D9A84E", note: "#C2B6EC", p: "#9584CC" };
  const evKind = e => e.kind === "objective" ? e.monster : e.kind === "building" ? (/inhib/i.test(e.label) ? "inhib" : "building") : e.kind;
  const objSide = e => e.ours == null ? "unk" : (e.ours ? "ours" : "theirs");
  const evColor = e => e.kind === "kill" || e.kind === "knock" ? COL.good : e.kind === "death" || e.kind === "knocked" ? COL.bad : e.kind === "assist" ? COL.neu : COL[objSide(e) === "unk" ? "neu" : objSide(e)];
  const evText = e => {
    if ((e.kind === "objective" || e.kind === "building") && e.ours == null) return `${esc(e.label)} <span class="tag">· taker unclear</span>`;
    if (e.kind === "objective") return e.ours ? `${esc(e.label)} <span class="tag">· ${e.mine ? "you took part" : "without you"}</span>` : `${esc(e.label)} <span class="tag">· enemy took it</span>`;
    if (e.kind === "building") return e.ours ? `Took ${esc(e.label.toLowerCase())}` : `Lost ${esc(e.label.toLowerCase())}`;
    return esc(e.label);
  };
  const evChamp = e => { const m = e.label.match(/(?:Killed by|Killed|Assist on)\s+(.+)$/); return m ? m[1] : null; };
  const UI = {
    play: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M4.5 2.8v10.4L13 8z" fill="currentColor"/></svg>',
    pause: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M4 3h3v10H4zM9 3h3v10H9z" fill="currentColor"/></svg>',
    back: '<svg viewBox="0 0 22 16" width="22" height="16"><path d="M8.5 3.5A5 5 0 1 1 4 8" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M8.6 1.2v4.6L5 3.5z" fill="currentColor"/><text x="15.5" y="15" font-size="7.5" font-family="Plex Mono, monospace" font-weight="600" fill="currentColor">5</text></svg>',
    fwd: '<svg viewBox="0 0 22 16" width="22" height="16"><path d="M7.5 3.5A5 5 0 1 0 12 8" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M7.4 1.2v4.6L11 3.5z" fill="currentColor"/><text x="15.5" y="15" font-size="7.5" font-family="Plex Mono, monospace" font-weight="600" fill="currentColor">5</text></svg>',
    fback: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M3.5 3h1.6v10H3.5zM13 3v10L6.5 8z" fill="currentColor"/></svg>',
    ffwd: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M10.9 3h1.6v10h-1.6zM3 3v10l6.5-5z" fill="currentColor"/></svg>',
    vol: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M2 6h2.6L8 3v10L4.6 10H2z" fill="currentColor"/><path d="M10.4 5.4a3.6 3.6 0 0 1 0 5.2M12.3 3.6a6 6 0 0 1 0 8.8" fill="none" stroke="currentColor" stroke-width="1.3"/></svg>',
    mute: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M2 6h2.6L8 3v10L4.6 10H2z" fill="currentColor"/><path d="M10.5 6l4 4M14.5 6l-4 4" stroke="currentColor" stroke-width="1.3"/></svg>',
    full: '<svg viewBox="0 0 16 16" width="16" height="16"><path d="M2.5 6V2.5H6M10 2.5h3.5V6M13.5 10v3.5H10M6 13.5H2.5V10" fill="none" stroke="currentColor" stroke-width="1.4"/></svg>',
    restore: '<svg viewBox="0 0 12 12" width="12" height="12"><rect x="2.2" y="3.8" width="6" height="6" fill="none" stroke="currentColor" stroke-width="1.2"/><path d="M4 3.8V2.2h5.8V8H8.2" fill="none" stroke="currentColor" stroke-width="1.2"/></svg>',
    maximize: '<svg viewBox="0 0 12 12" width="12" height="12"><rect x="2.2" y="2.2" width="7.6" height="7.6" fill="none" stroke="currentColor" stroke-width="1.2"/></svg>',
  };

  /* ---------- data: library rows, the bound game and its derived numbers ---------- */
  let D = null, DDL = null, lib = [], G = null;
  let DUR = 1800, OFF = 0, ME = null, OPP = null, ICON = {}, ser = [], deaths = [], kills = [];
  let after14 = 0, after14Rate = 0, deathsOwnHalf = 0, deathsAfterKill = 0, myTeam = [], theirTeam = [], goldRank = 0, dmgRank = 0;
  const VM = {};                              // id -> Promise<view model> (real mode)
  const at = (m, k) => (ser[Math.min(m, ser.length - 1)] || {})[k];
  const frameAt = m => G.frames[Math.max(0, Math.min(G.frames.length - 1, m))];
  const fp = (m, id) => frameAt(m).players.find(p => p.id === id);
  const ownHalf = e => G.side === "Blue" ? (e.x + e.y < 14870) : (e.x + e.y > 14870);
  const teamOf = id => G.players.filter(p => p.team === id);
  const sum = (arr, k) => arr.reduce((a, p) => a + p[k], 0);
  const ord = n => n + (n === 1 ? "st" : n === 2 ? "nd" : n === 3 ? "rd" : "th");
  const wins = rows => rows.filter(g => g.result === "Victory").length;
  const cursorMin = () => Math.max(0, Math.min(Math.max(0, G.frames.length - 1), Math.floor(gsOf(S.t) / 60)));  // frame at or before the cursor
  const selRow = () => lib.find(g => g.id === S.selId) || lib[0];
  const VID = () => $("#video");
  const clipStart = () => (G && G.video && G.video.clipStartS) || 0;

  function bindGame(g) {
    const same = G && G.id === g.id;
    G = g;
    if (!g._bound) { g.notes = g.notes.map((n, i) => ({ id: n.id != null ? n.id : "demo-" + i, t: +n.t, text: n.text })); g._bound = true; }
    OFF = g.offset != null ? g.offset : (g.events.length ? +(g.events[0].t - g.events[0].game_s).toFixed(2) : 0);
    // length: the video's real duration (known once it loaded) first, then the sidecar's (g.durationS, from the library row), then the match's
    DUR = REAL && g._videoDur ? Math.max(1, g._videoDur - OFF) : g.durationS || g._videoDur || 1800;
    ME = g.players.find(p => p.me) || null;
    OPP = g.players.find(p => p.oppJungler) || null;
    ICON = {}; g.players.forEach(p => { ICON[p.champion] = asset(p.championIcon); });
    ser = g.series || [];
    deaths = g.events.filter(e => e.kind === "death");
    kills = g.events.filter(e => e.kind === "kill");
    if (!g.statless) {
      after14 = g.glance.deaths.total - g.glance.deaths.before14;
      after14Rate = DUR > 840 ? after14 / ((DUR - 840) / 600) : 0;
      deathsOwnHalf = deaths.filter(ownHalf).length;
      deathsAfterKill = deaths.filter(d => kills.some(k => k.t < d.t && d.t - k.t <= 90)).length;
      myTeam = teamOf(ME.team); theirTeam = teamOf(ME.team === 100 ? 200 : 100);
      goldRank = myTeam.slice().sort((a, b) => b.gold - a.gold).indexOf(ME) + 1;
      dmgRank = myTeam.slice().sort((a, b) => b.damage - a.damage).indexOf(ME) + 1;
    }
    S.notes = g.notes;
    if (!same) { S.editing = null; S.hoverGs = null; if (REAL) S.audio = new Set(["Mix"]); }
  }

  function getVM(id) {
    if (!REAL) return Promise.resolve(id === D.game.matchId ? D.game : null);
    return VM[id] || (VM[id] = (async () => {
      const r = await API.get("game/" + enc(id));
      const d = await RiftModel.dd(r.game && r.game.gameVersion);
      const g = RiftModel.buildGame(r, d);
      const row = lib.find(x => x.id === id);
      if (row) { RiftModel.rowFromGame(row, g); row.notes = g.notes.length; }
      if (g.statless && !g.fortnite) setTimeout(() => { if (VM[id] && S.view === "library") delete VM[id]; }, 0); // ask again next time: the client may be open by then
      return g;
    })().catch(e => { delete VM[id]; throw e; }));
  }
  async function getTracks(id) {
    // tracks silent for the whole recording (no Discord call, no music) are left out of the picker; Mix always stays
    // (Jason 2026-12-09). The file keeps them; ids stay the file's track numbers.
    try { const t = await API.get("tracks/" + enc(id)); const keep = (t || []).filter(x => x.n === 1 || !x.silent); return keep.length ? keep.map(x => ({ id: x.n, name: x.name })) : [{ id: 1, name: "Mix" }]; }
    catch (e) { return [{ id: 1, name: "Mix" }]; }
  }

  // the expanded game list floats over the player; a click anywhere else folds it away
  document.addEventListener("pointerdown", ev => {
    if (!S.railMin && S.view === "review" && !ev.target.closest(".rail")) { S.railMin = true; rail(); }
  });
  // A rebuilt control under the mouse gets its :hover a frame late, and the 140 ms colour easing then replays it as a
  // flash; transitions are off for the two frames after a rebuild (feel4 #5).
  function calm(el) { if (!el) return; el.classList.add("calm"); requestAnimationFrame(() => requestAnimationFrame(() => el.classList.remove("calm"))); }
  /* ---------- toast ---------- */
  let toastTimer = null;
  // act: one {label, fn} shown as a link (e.g. "What's new"), or a list shown as buttons ({label, fn, icon, pri}: the saved
  // clip's Copy / Show in folder); sub = a quieter second line. The toast stays while the pointer is on it.
  function toast(msg, bad, act, ms, sub) {
    let t = $("#toast");
    if (!t) { t = h("div", "toast"); t.id = "toast"; t.setAttribute("role", "status");
      t.addEventListener("pointerenter", () => clearTimeout(toastTimer));
      t.addEventListener("pointerleave", () => { if (t.classList.contains("show")) { clearTimeout(toastTimer); toastTimer = setTimeout(() => { t.className = "toast"; }, 2500); } }); }
    const host = document.fullscreenElement || document.body; if (t.parentNode !== host) { host.appendChild(t); void t.offsetWidth; }   // visible in full screen too; reflow so the first one slides in
    const acts = !act ? [] : Array.isArray(act) ? act : [act], btns = Array.isArray(act);
    t.className = "toast show" + (bad ? " bad" : "") + (btns ? " rich" : ""); t.textContent = "";
    const body = h("div", "toast-b"); body.appendChild(h("div", "toast-m")).textContent = msg;
    if (sub) body.appendChild(h("div", "toast-s")).textContent = sub;
    t.appendChild(body);
    if (acts.length) {
      const row = btns ? h("div", "toast-acts") : t;
      acts.forEach(a => { const b = h("button", btns ? `btn sm ${a.pri ? "pri" : "ghost"} toast-act` : "lnk toast-act", (a.icon || "") + esc(a.label)); b.type = "button";
        b.onclick = () => { t.className = "toast"; a.fn(); }; row.appendChild(b); });
      if (btns) t.appendChild(row);
    }
    clearTimeout(toastTimer); toastTimer = setTimeout(() => { t.className = "toast"; }, ms || 5000);
  }

  /* ================= TITLE BAR ================= */
  function titlebar() {
    const crumb = !G ? "" : G.statless ? esc(G.champion) : `${esc(G.champion)} vs ${esc(G.opponent)}`;
    $("#tbSet").classList.toggle("on", S.view === "settings");
    const LIB = `<button class="crumb-lnk" type="button" title="Back to the library">Library</button>`;
    $("#tbCrumb").innerHTML = S.view === "settings" ? `<span class="sep">/</span>${LIB}<span class="sep">/</span>Settings` : S.view === "clips" ? `<span class="sep">/</span>${LIB}<span class="sep">/</span>Clips` : S.view === "review" && G
      ? `<span class="sep">/</span>${LIB}<span class="sep">/</span>Review<span class="sep">/</span>${crumb}${G.matchId && !G.statless ? `<span class="sep">/</span><span class="mono" style="font-size:12px">${esc(G.matchId)}</span>` : ""}`
      : `<span class="sep">/</span>Library`;
    // the recorder's state lives on the Recorder button next to the gear (recButton)
    const st = "";
    if ($("#tbStatus").innerHTML !== st) $("#tbStatus").innerHTML = st;
    recButton(); updButton();
    document.body.classList.toggle("maxed", S.max);
    $("#tbMax").innerHTML = S.max ? UI.restore : UI.maximize;
    $("#tbMax").title = S.max ? "Restore" : "Maximise";
  }
  function windowAction(a) { if (REAL) API.call("POST", "window/" + a).catch(() => {}); }
  function titlebarInit() {
    $("#tbSet").onclick = () => toggleSettings();
    $("#tbMin").onclick = () => windowAction("minimize");
    // the icon follows the real window size (resize event), not a local guess: double-click on the caption, Win+Up and snapping change it too (A8)
    $("#tbMax").onclick = () => { windowAction(S.max ? "restore" : "maximize"); if (!REAL) { S.max = !S.max; titlebar(); } };
    $("#tbCrumb").addEventListener("click", ev => { if (ev.target.closest(".crumb-lnk")) setView("library"); });
    $("#tbClose").onclick = () => windowAction("close");
    const bar = $(".titlebar");
    // CSS app-region handles the drag where WebView2 supports it; otherwise the page asks the exe to start one
    // (only once the mouse moves 3 px, so a double-click still reaches maximise/restore)
    let down = null;
    bar.addEventListener("mousedown", ev => { down = ev.button === 0 && !ev.target.closest(".tb-win, .crumb-lnk") ? [ev.clientX, ev.clientY] : null; });
    addEventListener("mousemove", ev => {
      if (!down) return;
      if (!(ev.buttons & 1)) { down = null; return; }
      if (Math.abs(ev.clientX - down[0]) + Math.abs(ev.clientY - down[1]) >= 3) { down = null; windowAction("drag"); }
    });
    addEventListener("mouseup", () => { down = null; });
    bar.addEventListener("dblclick", ev => { if (!ev.target.closest(".tb-win, .crumb-lnk")) $("#tbMax").onclick(); });
    // frameless window: invisible 5 px edges and 10 px corners start a native resize (POST /api/window/resize/<dir>)
    ["n", "s", "e", "w", "ne", "nw", "se", "sw"].forEach(dir => {
      const z = h("div", "rz rz-" + dir); z.setAttribute("aria-hidden", "true");
      z.addEventListener("mousedown", ev => { if (ev.button !== 0 || S.max) return; ev.preventDefault(); windowAction("resize/" + dir); });
      document.body.appendChild(z);
    });
  }

  /* ================= QUEUE / MODE TABS (wave 3) ================= */
  // Jason 2026-12-03: "ARAM mixed in with flex mixed in with solo queue ... look at some websites, see how they do it".
  // dpm.lol / tracker.gg / u.gg: one queue at a time, the numbers below follow the tab, "All" stays. The tab drives the
  // list, the summary numbers, the day badges, the deaths chart, the by-champion table and the review rail.
  const MODES = RiftModel.MODES, modeOf = RiftModel.modeOf;
  const RIFT3 = new Set(["solo", "flex", "normal"]);
  const modeInfo = k => MODES.find(m => m.key === k) || MODES[0];
  // with Fortnite games in the library the queue tabs belong to League: they show (and filter) only under League
  const curMode = () => fnCount() && S.game !== "league" ? "all" : modeInfo(S.mode).key;
  // which numbers mean something in a mode: rift = W–L, deaths judged against 5, CS/min; loose (ARAM, URF ...) = W–L,
  // deaths not judged, KDA; arena = no W–L (placements), deaths, KDA; none = Practice Tool / custom / unknown queue
  const modeKind = k => RIFT3.has(k) || k === "all" ? "rift" : k === "aram" || k === "other" ? "loose" : k === "arena" ? "arena" : "none";
  // the game filter (2026-12-08): All / League / Fortnite, shown only once there is a Fortnite game. Fortnite rows never count
  // in League's numbers (statRow needs a K/D/A from match data) and never sit in a queue tab other than All.
  const fnCount = () => lib.filter(isFn).length;
  const curGame = () => fnCount() ? S.game : "all";
  const inGame = g => { const k = curGame(); return k === "all" || (k === "fortnite") === isFn(g); };
  const modeCounts = () => { const L = lib.filter(inGame), n = { all: L.length }; L.forEach(g => { const k = modeOf(g); n[k] = (n[k] || 0) + 1; }); return n; };
  const inMode = g => { if (!inGame(g)) return false; const m = curMode(); return m === "all" || modeOf(g) === m || g.id === S.stick; };
  function setGame(k) {
    if (S.game === k) return;
    S.game = k; S.stick = null; if (REAL) pref("game", k);
    if (k === "fortnite") S.fChamp = "";
    if (S.view === "library") { libview(); const b = $("#libview .lv-games .mtab.on"); if (b && viaKey) b.focus({ preventScroll: true }); } else rail();
  }
  function gameBar() {
    const all = lib.length, fn = fnCount(), cur = curGame();
    const bar = h("div", "lv-modes lv-games"); bar.setAttribute("role", "tablist"); bar.setAttribute("aria-label", "Game");
    [["all", "All games", all, ""], ["league", "League", all - fn, "league"], ["fortnite", "Fortnite", fn, "fortnite"]].forEach(([k, label, c, glyph]) => {
      const on = k === cur, b = h("button", "mtab" + (on ? " on" : "") + (c ? "" : " none"), `${glyph ? gg(glyph, on ? "#C2B6EC" : "#8C85A0", 14) : ""}<span class="t">${label}</span><span class="n">${c}</span>`);
      b.type = "button"; b.dataset.game = k; b.setAttribute("role", "tab"); b.setAttribute("aria-selected", on); b.tabIndex = on ? 0 : -1;
      if (!c && !on) b.disabled = true;
      b.onclick = () => setGame(k); bar.appendChild(b);
    });
    bar.addEventListener("keydown", ev => {
      if (ev.key !== "ArrowLeft" && ev.key !== "ArrowRight") return;
      const bs = [...bar.querySelectorAll(".mtab:not(:disabled)")], i = bs.indexOf(document.activeElement); if (i < 0) return;
      ev.preventDefault(); ev.stopPropagation();
      setGame(bs[(i + (ev.key === "ArrowRight" ? 1 : bs.length - 1)) % bs.length].dataset.game);
    });
    return bar;
  }
  // games whose numbers go into averages, W–L and charts: in All only Summoner's Rift ranked + normal (a Practice Tool
  // "Victory 0/0/0" or an ARAM 38/13/12 at 3.9 CS/min made the numbers lie, real library 2026-12-01); in a tab, that tab's games
  const statRow = g => { const m = curMode(); return !!(g && g.kda) && modeKind(m) !== "none" && (m === "all" ? RIFT3.has(modeOf(g)) : modeOf(g) === m); };
  // lanes and objectives only mean something on Summoner's Rift: ARAM / Arena / Practice rows don't say "vs <someone>"
  const laneGame = g => !["aram", "arena", "practice"].includes(modeOf(g));
  function setMode(k) {
    if (S.mode === k) return;
    S.mode = k; S.stick = null; if (REAL) pref("mode", k);
    if (S.view === "library") { libview(); const b = $("#libview .mtab.on"); if (b && viaKey) b.focus({ preventScroll: true }); } else rail();
  }
  function modeBar() {
    const n = modeCounts(), cur = curMode();
    const bar = h("div", "lv-modes"); bar.setAttribute("role", "tablist"); bar.setAttribute("aria-label", "Queue");
    MODES.filter(m => m.key === "all" || m.core || n[m.key] || m.key === cur).forEach(m => {
      const c = n[m.key] || 0, on = m.key === cur;
      const b = h("button", "mtab" + (on ? " on" : "") + (c ? "" : " none"), `<span class="t">${m.tab}</span><span class="n">${c}</span>`);
      b.type = "button"; b.dataset.mode = m.key; b.setAttribute("role", "tab"); b.setAttribute("aria-selected", on); b.tabIndex = on ? 0 : -1;
      b.title = m.key === "all" ? "Every game; the numbers count Ranked Solo/Duo, Ranked Flex and Normal only"
        : m.key === "unknown" ? "No match data and no queue in the file: the League client can tell once it's open"
        : c ? `${m.tab} only` : `No ${m.tab} games yet`;
      if (!c && !on) b.disabled = true;
      b.onclick = () => setMode(m.key);
      bar.appendChild(b);
    });
    // Left / Right move along the tabs (a tablist is one Tab stop)
    bar.addEventListener("keydown", ev => {
      if (ev.key !== "ArrowLeft" && ev.key !== "ArrowRight") return;
      const bs = [...bar.querySelectorAll(".mtab:not(:disabled)")], i = bs.indexOf(document.activeElement); if (i < 0) return;
      ev.preventDefault(); ev.stopPropagation();
      const nb = bs[(i + (ev.key === "ArrowRight" ? 1 : bs.length - 1)) % bs.length]; setMode(nb.dataset.mode);
    });
    return bar;
  }

  /* ================= FORTNITE ROWS (2026-12-08) ================= */
  // No match data: the row says what the recorder knows. Kills (eliminations) and knocks come from Fortnite's replay file,
  // deaths from its log; a row without kill data shows deaths only.
  const nWord = (n, one, many) => `${n} ${n === 1 ? one : many || one + "s"}`;
  function fnDeathTxt(f) { const d = f.deaths; return !d.length ? (f.elims ? "survived (no death recorded)" : "no death recorded") : d.length === 1 ? "died " + m_ss(d[0]) : nWord(d.length, "death"); }
  const fnShort = g => { const f = g.fn; return f.elims ? `${nWord(f.kills, "elim")}${f.placement ? " · #" + f.placement : ""} · ${fnDeathTxt(f)}` : fnDeathTxt(f); };
  const fnIcon = (size, cls) => `<span class="fnico${cls ? " " + cls : ""}" style="width:${size}px;height:${size}px">${gg("fortnite", "#C2B6EC", Math.round(size * .56))}</span>`;
  // the at-a-glance block for a Fortnite game (library panel and the review's right column): counts + jumpable times
  function fnGlanceHTML(f, events) {
    const ev = events || [].concat(f.deaths.map(t => ({ t, kind: "death" })));
    // Elims = the events the game credited (one per elim: his kill, or his knock when someone else finished it), so the
    // chips agree with the count; kills the game didn't credit to him (finishing someone else's knock) sit quieter under
    // Finished. Without credited flags (older sidecars) every kill is an elim.
    const hasCred = ev.some(e => typeof e.credited === "boolean");
    const groups = { elim: hasCred ? ev.filter(e => e.credited === true) : ev.filter(e => e.kind === "kill"), finished: hasCred ? ev.filter(e => e.kind === "kill" && e.credited !== true) : [] };
    const pick = kind => groups[kind] || ev.filter(e => e.kind === kind);
    const chips = kind => pick(kind).map(e => `<button class="tchip ${kind === "death" || kind === "knocked" ? "bad" : kind === "finished" ? "mute" : "good"}" data-t="${e.t}" data-k="${e.kind}" title="${esc((e.label || e.kind) + " · " + m_ss(e.t))}">${m_ss(e.t)}</button>`).join("");
    const stat = (v, l, c) => `<div class="fn-st"><div class="v ${c || ""}">${v}</div><div class="l">${l}</div></div>`;
    const kd = f.elims ? [...(f.placement ? [stat("#" + f.placement, "Place")] : []), stat(f.kills, f.kills === 1 ? "Elim" : "Elims", "good"), stat(f.knocks, f.knocks === 1 ? "Knock" : "Knocks"), stat(f.deaths.length, f.deaths.length === 1 ? "Death" : "Deaths", f.deaths.length ? "bad" : "")]
      : [stat(f.deaths.length, f.deaths.length === 1 ? "Death" : "Deaths", f.deaths.length ? "bad" : "")];
    const row = (lab, kind, tip) => pick(kind).length ? `<div class="fn-times${kind === "finished" ? " quiet" : ""}"${tip ? ` title="${tip}"` : ""}><span class="lbl-caps">${lab}</span><div class="chips">${chips(kind)}</div></div>` : "";
    return `<section class="sec fn-glance"><h4>This match <span>click a time to jump</span></h4>
      <div class="fn-stats">${kd.join("")}</div>
      ${row("Elims", "elim", "The elims the game counted for you")}${row("Finished", "finished", "Kills the game credited to someone else (you finished their knock): not in your elim count")}${row("Knocks", "knock")}${row("Knocked", "knocked")}${row("Deaths", "death")}
      <p class="na fn-why">${f.elims ? "Elims and placement are the game's own numbers, from its replay file; every kill and knock is marked on the timeline." : "Deaths come from Fortnite's log. Kills come from its replay file, and this match has none saved."} Fortnite has no match stats like League's, so there is no result, damage or gold here.</p></section>`;
  }

  /* ================= LIBRARY RAIL ================= */
  function kdaHTML(k) { return `${k[0]}<span class="s">/</span><span class="d">${k[1]}</span><span class="s">/</span>${k[2]}`; }
  function counts(g) {
    const n = g.notes;
    return n == null ? "" : `<span class="cnt"><span class="${n ? "hasn" : "zero"}" title="${plural(n, "note")}">${ic("note", n ? COL.note : "#5a546b", 12)}${n}</span></span>`;
  }
  const keptTag = g => g.kept ? `<span class="kept-tag" title="Kept: never deleted automatically">${ic("star", COL.mark, 12)}Kept</span>` : "";
  const rowTint = g => isFn(g) ? "nost fn" : !g.kda ? "nost" : g.result === "Victory" ? "win" : "loss";
  // The rail collapses to a 64 px column of champion icons (fix wave 2: at 1920x1080 the video is limited by width, so
  // the rail's 188 px go to the video); « / » toggles it and the choice is remembered.
  function rail() {
    const r = $("#rail"); r.innerHTML = ""; calm(r);
    const min = S.railMin;
    $("#app").classList.toggle("rail-min", min);
    // the rail follows the library's queue tab (the open game stays in it even when it is from another queue)
    const games = lib.filter(g => inMode(g) || g.id === S.openId), st = games.filter(statRow), w = wins(st), mk = curMode();
    const head = h("div", "rail-head");
    head.innerHTML = min ? `<button class="rtog" title="Show the game list">»</button>`
      : `<div class="row"><span class="lbl-caps">${mk === "all" ? "Library" : esc(modeInfo(mk).tab)}</span><span class="rec">${plural(games.length, "game")}${st.length && modeKind(mk) !== "arena" ? ` · ${w}W ${st.length - w}L` : ""}</span><button class="rtog" title="Collapse the list: more room for the video">«</button></div>
      <div class="form">${st.slice(0, 11).reverse().map(g => `<i class="${g.result === "Victory" ? "w" : ""}" title="${esc(g.champion)} ${g.result}"></i>`).join("")}</div>`;
    head.querySelector(".rtog").onclick = ev => { ev.stopPropagation(); S.railMin = !S.railMin; if (REAL) pref("railMin", S.railMin); rail(); };
    r.appendChild(head);
    const list = h("div", "rail-list");
    let day = null;
    games.forEach(g => {
      const dk = dayKey(g.date);
      if (dk !== day) {
        day = dk;
        const same = modeKind(mk) === "arena" ? [] : games.filter(x => dayKey(x.date) === dk && statRow(x)), w2 = wins(same);
        list.appendChild(min ? h("div", "day", dk) : h("div", "day", `<span>${weekday(g.date)} ${dk}</span><span${same.length > 1 ? ` title="${plural(w2, "win")}, ${plural(same.length - w2, "loss", "losses")}"` : ""}>${same.length > 1 ? `${w2}W ${same.length - w2}L` : ""}</span>`));
      }
      const row = h("div", "gr " + rowTint(g) + (G && g.id === G.id && S.view === "review" ? " sel" : ""));
      if (isFn(g)) {
        row.innerHTML = min ? `<div class="ch">${fnIcon(42)}${g.kept ? `<span class="mstar">${ic("star", COL.mark, 12)}</span>` : ""}</div>`
          : `<div class="ch">${fnIcon(42)}</div><div><div class="kda nm">Fortnite${g.kept ? `<span class="star" title="Kept">${ic("star", COL.mark, 12)}</span>` : ""}</div><div class="sub">${esc(fnShort(g))}</div></div>
            <div class="meta"><span class="len">${lenTxt(g.durationS)}</span>${counts(g)}</div>`;
        row.title = `Fortnite · ${fnShort(g)} · ${lenTxt(g.durationS)}${g.kept ? " · kept" : ""}`;
        row.onclick = () => openGame(g.id); kbRow(row);
        list.appendChild(row);
        return;
      }
      if (min) {
        row.innerHTML = `<div class="ch">${IMG(g.championIcon, 'class="c"')}${g.opponentIcon && laneGame(g) ? IMG(g.opponentIcon, 'class="o"') : ""}${g.kept ? `<span class="mstar">${ic("star", COL.mark, 12)}</span>` : ""}</div>`;
        row.title = `${g.champion}${g.kda ? ` ${g.kda.join(" / ")}${laneGame(g) ? ` vs ${g.opponent || "?"}` : ""}` : " · no stats yet"}${g.queue ? " · " + g.queue : ""} · ${lenTxt(g.durationS)}${g.kept ? " · kept" : ""}`;
        row.onclick = () => openGame(g.id); kbRow(row);
        list.appendChild(row);
        return;
      }
      const star = g.kept ? `<span class="star" title="Kept">${ic("star", COL.mark, 12)}</span>` : "";
      row.innerHTML = `<div class="ch">${IMG(g.championIcon, 'class="c"')}${g.opponentIcon && laneGame(g) ? IMG(g.opponentIcon, `class="o" title="vs ${esc(g.opponent)}"`) : ""}</div>
        ${g.kda ? `<div><div class="kda">${kdaHTML(g.kda)}${star}</div><div class="sub">${g.csPerMin.toFixed(1)} CS/m · ${laneGame(g) ? "vs " + esc(g.opponent || "?") : esc(g.queue)}</div></div>`
          : `<div><div class="kda nm">${esc(g.champion)}${star}</div><div class="sub">No stats yet</div></div>`}
        <div class="meta"><span class="len">${lenTxt(g.durationS)}</span>${counts(g)}</div>`;
      row.onclick = () => openGame(g.id); kbRow(row);
      list.appendChild(row);
    });
    r.appendChild(list);
    const foot = h("div", "rail-foot");
    foot.innerHTML = min ? `<button class="rtog" id="toLib" title="All games (the library)">≡</button>`
      : `<button class="btn ghost sm" id="toLib">All games</button><span>${ic("star", COL.mark, 12)} kept games are never auto-deleted</span>`;
    r.appendChild(foot);
    $("#toLib").onclick = () => setView("library");
  }

  /* ================= TRANSPORT ================= */
  // keep keyboard focus across a re-render (A7): remember the focused button's index, put it back after; only after a key press, so a mouse click doesn't leave a button that eats Space
  let viaKey = false;
  addEventListener("keydown", () => { viaKey = true; }, true);
  addEventListener("pointerdown", () => { viaKey = false; }, true);
  function focusIdx(box) { const a = document.activeElement; return viaKey && a && box.contains(a) ? [...box.querySelectorAll("button")].indexOf(a) : -1; }
  function focusBack(box, i) { if (i >= 0) { const b = box.querySelectorAll("button")[i]; if (b) b.focus({ preventScroll: true }); } }
  function transport() {
    const tr = $("#transport"), fi = focusIdx(tr); tr.innerHTML = ""; calm(tr);
    $("#app").classList.toggle("playing", S.playing);
    const b = (cl, html, title, fn) => { const x = h("button", "tbtn " + cl, html); x.title = title; x.onclick = fn; tr.appendChild(x); return x; };
    b("play", S.playing ? UI.pause : UI.play, "Play / pause (Space)", togglePlay);
    b("b5", UI.back, "Back 5 s (←)", () => seek(S.t - 5));
    b("b5", UI.fwd, "Forward 5 s (→)", () => seek(S.t + 5));
    b("fr", UI.fback, "Previous frame (,)", () => seek(S.t - 1 / 60));
    b("fr", UI.ffwd, "Next frame (.)", () => seek(S.t + 1 / 60));
    tr.appendChild(h("div", "ttime", `<span id="tNow">${timeTxt()}</span> <span class="tot">/ ${mmss(DUR)}</span>`));
    b("speed ctl", S.speed.toFixed(2).replace(/0$/, "") + "×", "Playback speed (click to change)", () => {
      const sp = [0.25, 0.5, 1, 1.5, 2]; S.speed = sp[(sp.indexOf(S.speed) + 1) % sp.length];
      VID().playbackRate = S.speed; Object.values(AUD).forEach(a => { a.playbackRate = S.speed; }); transport();
    });
    const cb = h("button", "clip-btn" + (CL.on ? " on" : ""), `${UIC.scissors(15)}<span class="t">${CL.on ? "Clipping" : "Clip"}</span><kbd>C</kbd>`);
    cb.title = CL.on ? "Leave clip mode without saving (C or Esc)" : "Clip a moment: trim it and save a video for Discord (C)";
    cb.setAttribute("aria-pressed", CL.on); cb.onclick = () => CL.on ? clipClose() : clipFromKey(); tr.appendChild(cb);
    tr.appendChild(h("div", "tgrow"));
    const custom = !S.audio.has("Mix");
    const au = h("div", "audio" + (custom ? " custom" : "")); au.appendChild(h("span", "lbl-caps", "Audio"));
    const seg = h("div", "seg");
    (G.audioTracks || [{ id: 1, name: "Mix" }]).forEach(a => {
      const on = S.audio.has(a.name), mix = a.name === "Mix";
      const c = h("button", "segb" + (on ? " on" : "") + (mix ? " mix" : " trk"), (on && !mix ? `<span class="spk">${ic("speaker", "#fff", 12)}</span>` : `<i class="box"></i>`) + esc(a.name));
      c.title = mix ? "Everything, as recorded (the video's own sound)" : (on ? "Stop" : "Play") + " the " + a.name + " track, in sync with the video";
      c.onclick = () => {
        if (mix) S.audio = new Set(["Mix"]);
        else { S.audio.delete("Mix"); S.audio.has(a.name) ? S.audio.delete(a.name) : S.audio.add(a.name); if (!S.audio.size) S.audio.add("Mix"); }
        applyAudio(); transport();
      };
      seg.appendChild(c);
    });
    au.appendChild(seg);
    if (custom) { const ro = h("span", "aread"); ro.id = "aread"; au.appendChild(ro); }
    tr.appendChild(au);
    const vol = h("div", "vol", `<button class="vbtn" title="Mute">${S.muted ? UI.mute : UI.vol}</button><div class="bar" title="Volume"><i style="width:${S.vol * 100}%"></i><b style="left:${S.vol * 100}%"></b></div>`);
    vol.querySelector(".vbtn").onclick = () => { S.muted = !S.muted; applyVolume(); transport(); };
    const bar = vol.querySelector(".bar");
    const setVol = ev => { const r = bar.getBoundingClientRect(); S.vol = Math.max(0, Math.min(1, (ev.clientX - r.left) / r.width)); S.muted = false; applyVolume();
      bar.querySelector("i").style.width = S.vol * 100 + "%"; bar.querySelector("b").style.left = S.vol * 100 + "%"; };
    bar.onmousedown = ev => { setVol(ev); const mv = e => setVol(e), up = () => { removeEventListener("mousemove", mv); removeEventListener("mouseup", up); }; addEventListener("mousemove", mv); addEventListener("mouseup", up); };
    tr.appendChild(vol);
    tr.appendChild(h("div", "tsep"));
    const tl = h("button", "tl-btn", `<span class="ar">▲</span>Timeline<kbd>T</kbd>`);
    tl.title = "Show / hide the analysis timeline (T)"; tl.onclick = toggleTimeline; tr.appendChild(tl);
    b("", UI.full, S.fs ? "Leave full screen (F or Esc)" : "Full screen (F)", fullscreen);
    audioReadout(); fitTransport(); focusBack(tr, fi);
  }
  // The control row never squeezes or spills (design gate 2026-12-10: at 1280 wide the time wrapped to two lines and the
  // audio buttons wrapped onto the timeline ruler). Every item keeps its natural width (style.css); when they don't all fit
  // on one row, measured here, the audio picker gets its own second row and the stage reserves that height (--ctlh), so
  // the video and timeline move instead of being covered. The audio readout is left out of the measurement (it shrinks
  // into whatever room is left), so toggling a track never flips the layout.
  function fitTransport() {
    const tr = $("#transport"), st = $("#stage"); if (!tr || !tr.firstChild || !tr.clientWidth) return;
    tr.classList.remove("two"); tr.classList.add("fit");             // .fit hides the readout while measuring
    const two = tr.scrollWidth > tr.clientWidth + 1, slack = tr.querySelector(".tgrow")?.offsetWidth || 0;
    tr.classList.remove("fit"); tr.classList.toggle("two", two);
    if (two) st.style.setProperty("--ctlh", tr.offsetHeight + "px"); else st.style.removeProperty("--ctlh");
    const ro = $("#aread"); if (!ro) return;
    // the readout gets the room that is left on its row, never more (it ellipsizes; under 90 px it is not shown)
    const au = ro.parentElement, room = two ? au.clientWidth - [...au.children].filter(c => c !== ro).reduce((a, c) => a + c.offsetWidth + 10, 0) : slack - 16;
    ro.style.maxWidth = Math.max(0, Math.min(two ? 420 : 230, room)) + "px"; ro.style.display = room < 90 ? "none" : "";
  }
  // the clock under the video: tenths while paused, so a frame step (, .) shows a change (Regimen did the same)
  const timeTxt = () => { const gs = gsOf(S.t); return S.playing ? mmss(gs) : mmss(gs) + "." + Math.floor((Math.max(0, gs) % 1) * 10); };
  // Full screen = the player: video + seek bar + one control row on the left, the right panel (game head, tabs, notes)
  // on the right, like Regimen's player (fix wave 2; Jason: "it should keep the right panel up like it does in Regimen").
  // The big analysis timeline sits behind ▲ Timeline (T) there. Where element full screen is refused (headless tests),
  // the same layout fills the window instead (.pseudo). Toggles; Esc leaves.
  const PL = () => $("#player");
  function fullscreen() {
    const p = PL();
    if (document.fullscreenElement) { document.exitFullscreen().catch(() => {}); return; }
    if (p.classList.contains("pseudo")) { setFs(false); return; }
    if (p.requestFullscreen) p.requestFullscreen().catch(() => setFs(true, true)); else setFs(true, true);
  }
  function setFs(on, pseudo) {
    const p = PL(), was = S.fs;
    S.fs = !!on;
    p.classList.toggle("fs", S.fs); p.classList.toggle("pseudo", !!(S.fs && pseudo)); p.classList.toggle("tl-open", S.fs && S.fsTl);
    if (was !== S.fs && G && S.view === "review") transport();
    afterLayout();
  }
  document.addEventListener("fullscreenchange", () => {
    const on = document.fullscreenElement === PL(), was = S.fs;
    setFs(on, false);
    // the OS window covers the whole monitor too (no caption bar or taskbar), so the picture can use the full height
    if (REAL && on !== was) API.call("POST", "window/" + (on ? "fullscreen" : "unfullscreen")).catch(() => {});
  });
  const timelineShown = () => !S.fs || S.fsTl;
  function toggleTimeline() {
    if (!S.fs) return;                       // windowed: the timeline is always there
    S.fsTl = !S.fsTl; if (REAL) pref("fsTl", S.fsTl);
    PL().classList.toggle("tl-open", S.fsTl); afterLayout();
  }
  // widths changed (full screen, timeline toggle, rail toggle): measure again and redraw what depends on them
  function afterLayout() {
    curW = 0; SK.w = 0;
    requestAnimationFrame(() => { if (S.view !== "review" || !G) return; if (timelineShown() && !CL.on) { try { timeline(); } catch (e) { /* no game */ } } seekPaint(true); if (CL.on) clipStrip(); });
  }

  /* ================= TIMELINE (wave 3 redesign, W5, 2026-12-03) ================= */
  // Jason, on the old one: "really ugly, hard to read, doesn't really make sense, and the gold part is really confusing"
  // (two lines on two different scales sharing one plot, a fixed readout box over it, stacked rows with no meaning).
  // Now every row has one fixed meaning: You (kills + assists on top, deaths under them), objectives as "We took" /
  // "They took" rows tinted by side, Notes with their text where it fits. The gold plot shows ONE measure at a time
  // (League of Graphs' team gold advantage: one line, green where we lead, red where they do, a labelled scale whose ends
  // say who is ahead), switchable to his gold vs the opposing jungler; the value at the playhead / pointer is a signed
  // number in the label column (dpm.lol's signed diffs), with a dot on the line, instead of a box over the plot.
  const CURVE = { pad: 7, W: 0, H: 0, y: () => 0 };
  S.goldView = PREF.goldView === "you" ? "you" : "team";
  // The S initialiser's "railMin" line ends in a // comment that swallows "fs: false, fsTl: ..., resume: false", so fsTl
  // started undefined: timelineShown() was false in full screen and the playhead froze at its windowed position until T.
  // Set them here (W5; the initialiser line itself is left for the merge, other workers edit it).
  if (S.fs === undefined) S.fs = false;
  if (S.fsTl === undefined) S.fsTl = REAL ? !!PREF.fsTl : !!ST.fsTl;
  if (S.resume === undefined) S.resume = false;
  // his gold vs one opponent only means something when that opponent was found (Smite or same lane), not in ARAM
  const goldYouOK = () => !!(G && OPP && G.oppRole && !/player$/.test(G.oppRole) && ![450, 2400].includes(G.queueId));
  const goldKey = () => S.goldView === "you" && goldYouOK() ? "goldDiffVsOpp" : "teamGoldDiff";
  const LABW = 104;                           // the label column (also the notes strip's)
  function timeline() {
    const tl = $("#timeline"); tl.innerHTML = ""; tickLabs = [];
    const NS = !!G.statless;                  // A6: no stats = nothing for the You / objective rows or the gold plot: ruler + Notes only
    const FN = !!G.fortnite;                  // Fortnite: ruler, You (elims + knocks over deaths + knocked), Notes
    tl.classList.add("tl3"); tl.classList.toggle("nost", NS); tl.classList.toggle("fn", FN);
    const inDur = e => e.game_s <= DUR + 1;   // A15: markers past the video's real length would pile up at the right edge
    const add = (el, row) => { el.style.gridRow = row; tl.appendChild(el); return el; };
    const mk = (cl, inner, gs, title, t) => {
      const m = h("button", "mk " + cl, inner); m.style.left = pct(gs); m.title = title;
      m.onclick = ev => { ev.stopPropagation(); jump(t, leadOf(cl)); }; return m;
    };
    const laneW = Math.max(300, tl.clientWidth - LABW);
    // markers closer than `gap` px in one row are spread apart so none hides another (a few seconds at most): pushed right,
    // then pulled back left from the lane's end so the last ones (game-end towers) never run past it
    const spread = (items, gap) => {
      items.forEach((it, i) => { it.x = Math.max(0, Math.min(DUR, it.gs)) / DUR * laneW; it.p = i ? Math.max(it.x, items[i - 1].p + gap + items[i - 1].w) : it.x; });
      for (let i = items.length - 1; i >= 0; i--) items[i].p = Math.min(items[i].p, i < items.length - 1 ? items[i + 1].p - gap - items[i].w : laneW - 7 - items[i].w);
      items.forEach(it => { const n = it.p - it.x; if (Math.abs(n) > 0.4) it.el.style.marginLeft = n.toFixed(1) + "px"; });
    };

    // ruler: minute ticks, a label every 5 minutes
    add(h("div", "ln-label", ""), 1);
    const ruler = add(h("div", "lane ruler"), 1);
    // A14: the 3:00 label wins over a tick label next to it; which ones fit is measured in rulerFit(), not guessed (a fixed
    // 40 px rule missed at 1280 wide and "3:00 CLEAR" fused with "05:00")
    const hasClock = !NS && DUR > 200 && (G.role === "Jungle" || (!REAL && G.role == null));
    if (hasClock) { const c3 = h("span", "clock", "3:00 clear"); c3.style.left = pct(180); c3.title = "Full clear by 3:00 = 24 jungle CS"; ruler.appendChild(c3); tickLabs.push(c3); }
    for (let m = 0; m * 60 <= DUR; m++) {
      const t = h("i", "tick" + (m % 5 === 0 ? " five" : "")); t.style.left = pct(m * 60); ruler.appendChild(t);
      if (m % 5 === 0 && m > 0) { const l = h("span", "tlab", mmss(m * 60)); l.style.left = pct(m * 60); ruler.appendChild(l); tickLabs.push(l); }
    }

    let you = null, obj = null;
    if (FN) {
      const f = G.fn;
      add(h("div", "ln-label you", `<span>You</span><span class="kda">${f.elims ? `<b class="good">${f.kills}</b><i>/</i>` : ""}<b class="bad">${f.deaths.length}</b></span>`), 2);
      you = add(h("div", "lane you2"), 2);
      const up = [], down = [];
      G.events.filter(e => e.game_s <= DUR + 1).forEach(e => {
        const lo = e.kind === "death" || e.kind === "knocked", quiet = e.kind === "knock" || e.kind === "knocked" || (e.kind === "kill" && e.credited === false);
        const m = mk("em " + e.kind + (lo ? " lo" : " hi") + (quiet ? " quiet" : ""), ic(e.kind, evColor(e), quiet ? 12 : 14), e.game_s, `${m_ss(e.game_s)}  ${e.label}`, e.t);
        (lo ? down : up).push({ gs: e.game_s, w: 0, el: m });
        you.appendChild(evHook(m, e));
      });
      spread(up, 13); spread(down, 13);
    }
    if (!NS) {
      // YOU: kills and assists on the top row, deaths on the row under them; the label is the K / D / A in the same colours
      const k = G.glance.kda;
      add(h("div", "ln-label you", `<span>You</span><span class="kda"><b class="good">${k[0]}</b><i>/</i><b class="bad">${k[1]}</b><i>/</i><b class="neu">${k[2]}</b></span>`), 2);
      you = add(h("div", "lane you2"), 2);
      const up = [], down = [];
      G.events.filter(e => ["kill", "death", "assist"].includes(e.kind) && inDur(e)).forEach(e => {
        const lo = e.kind === "death";
        const m = mk("em " + e.kind + (lo ? " lo" : " hi"), ic(e.kind, evColor(e), e.kind === "assist" ? 12 : 14), e.game_s, `${m_ss(e.game_s)}  ${e.label}`, e.t - 2);
        (lo ? down : up).push({ gs: e.game_s, w: 0, el: m });
        you.appendChild(evHook(m, e));
      });
      spread(up, 13); spread(down, 13);

      // OBJECTIVES: "We took" row over "They took" row; epic monsters full size, towers and inhibitors smaller; taker
      // unclear in the game data (killer 0) sits grey between the rows
      add(h("div", "ln-label obj", `<span class="ours">We took</span><span class="theirs">They took</span>`), 3);
      obj = add(h("div", "lane obj2"), 3);
      const groups = [];
      G.events.filter(e => (e.kind === "objective" || e.kind === "building") && inDur(e)).forEach(e => {
        const g = groups[groups.length - 1];
        if (g && evKind(g.e) === evKind(e) && objSide(g.e) === objSide(e) && e.game_s - g.last < 30) { g.n++; g.last = e.game_s; }
        else groups.push({ e, n: 1, last: e.game_s });
      });
      const rowsP = { ours: [], theirs: [], unk: [] };
      groups.forEach(g => {
        const e = g.e, side = objSide(e), small = e.kind === "building";
        const m = mk("obj " + side + (small ? " bld" : ""), ic(evKind(e), evColor(e), small ? 12 : 14), e.game_s,
          `${m_ss(e.game_s)}  ${e.label}${g.n > 1 ? " ×" + g.n : ""} · ${side === "unk" ? "taker unclear in the game data" : side === "ours" ? "our team took it" : "their team took it"}${e.mine ? " · you took part" : ""}`, e.t - 3);
        if (g.n > 1) m.insertAdjacentHTML("beforeend", `<span class="n">×${g.n}</span>`);   // the count takes room to the right
        rowsP[side].push({ gs: e.game_s, w: g.n > 1 ? 16 : 0, el: m });
        obj.appendChild(evHook(m, e));
      });
      Object.values(rowsP).forEach(r => spread(r, 15));
    }

    // NOTES: the note's text runs to the right while there is room before the next one
    add(h("div", "ln-label", `<span>Notes</span>`), FN ? 3 : NS ? 2 : 4);
    const nl = add(h("div", "lane notes3"), FN ? 3 : NS ? 2 : 4);
    nl.id = "notesLane";
    notesLane(nl);

    // GOLD: one measure, its own scale
    if (!NS) {
      const lab = add(h("div", "curve-label g3"), 5);
      lab.id = "goldLab";
      goldLabel(lab);
      const cv = add(h("div", "curve"), 5);
      cv.id = "curve";
      requestAnimationFrame(() => drawCurve(cv));
      // any later size change (full screen, T, the rail, the window) redraws the plot and re-fits the note texts
      if (CURVE.ro) CURVE.ro.disconnect();
      if (window.ResizeObserver) (CURVE.ro = new ResizeObserver(() => {
        if (!CURVE.W || (Math.abs(cv.clientWidth - CURVE.W) < 1 && Math.abs(cv.clientHeight - CURVE.H) < 1)) return;
        drawCurve(cv); const n = $("#notesLane"); if (n) notesLane(n);
      })).observe(cv);
    }

    (FN ? [ruler, you, nl] : NS ? [ruler, nl] : [ruler, you, obj, nl]).forEach(lane => {
      for (let m = 5; m * 60 <= DUR; m += 5) { const v = h("i", "vgrid"); v.style.left = pct(m * 60); lane.appendChild(v); }
      laneScrub(lane);
    });
    const wrap = h("div"); wrap.style.cssText = "grid-column:2;grid-row:1/-1;position:relative;pointer-events:none;z-index:8";
    const line = h("div", "cursor", `<span class="chip" id="curChip"></span>`); line.id = "cursor";
    wrap.appendChild(line);
    wrap.appendChild(h("div", "hv", `<span class="chip"></span>`)).id = "hv";
    tl.appendChild(wrap);
    rulerFit();
    updateCursor(true);
  }
  // Ruler labels never touch each other (design gate 2026-12-10): measured after layout and on every resize. The 3:00 label
  // comes first in tickLabs and wins; a 5-minute label closer than 8 px to one already kept is hidden. Each kept label's
  // extent in lane pixels is stored for tickClear(), which fades the ones under the time chips.
  const RULER_GAP = 8;
  let chipW = 0;
  function rulerFit() {
    const ru = tickLabs.length && tickLabs[0].parentElement; if (!ru || !ru.clientWidth) return;
    const x0 = ru.getBoundingClientRect().left, kept = [];
    tickLabs.forEach(el => { el.style.display = ""; });
    const ext = tickLabs.map(el => { const r = el.getBoundingClientRect(); return [r.left - x0, r.right - x0]; });
    tickLabs.forEach((el, i) => {
      const [l, r] = ext[i], off = l < 0 || r > ru.clientWidth || kept.some(([a, b]) => l < b + RULER_GAP && r > a - RULER_GAP);
      if (off) { el.style.display = "none"; el._l = el._r = -1e9; } else { kept.push([l, r]); el._l = l; el._r = r; }
    });
    const c = $("#curChip"); if (c && c.textContent) chipW = c.offsetWidth;
    tickClear(true);
  }
  // press on a lane (not on a marker) and drag = scrub, like the seek bar; hovering any lane shows its time in the readout
  function laneScrub(el) {
    const gsAt = x => { const r = el.getBoundingClientRect(); return (x - r.left) / r.width * DUR; };
    el.addEventListener("pointerdown", ev => {
      if (ev.button !== 0) return;
      // a press on a marker: no move = the marker's own click (jump); a move of more than 3 px = scrub from there
      if (ev.target.closest(".mk, .cdot")) { pressMarker(ev, el, x => gsAt(x) + OFF, null, null); return; }
      S.hoverGs = null; startScrub(ev, el, x => gsAt(x) + OFF);
    });
    el.addEventListener("pointermove", ev => { if (SCR) return; S.hoverGs = Math.max(0, Math.min(DUR, gsAt(ev.clientX))); readout(); });
    el.addEventListener("pointerleave", () => { if (S.hoverGs != null) { S.hoverGs = null; readout(); } });
  }
  // (the second argument, a marker maker, is ignored: notes markers carry their text, so the lane builds its own)
  function notesLane(nl) {
    nl.querySelectorAll(".mk").forEach(x => x.remove());
    const W = nl.clientWidth || Math.max(300, $("#timeline").clientWidth - LABW);
    const items = S.notes.filter(x => gsOf(x.t) <= DUR + 1).map(x => ({ t: x.t, text: x.text })).sort((a, b) => a.t - b.t);
    items.forEach((x, i) => {
      const gs = gsOf(x.t), px = Math.max(0, Math.min(DUR, gs)) / DUR * W;
      const next = items[i + 1] ? Math.max(0, Math.min(DUR, gsOf(items[i + 1].t))) / DUR * W : W;
      const room = Math.min(next, W) - px - 22;
      const cl = "nt";
      const m = h("button", "mk " + cl, ic("note", COL.note, 12) + (room >= 44 ? `<span class="tx" style="max-width:${Math.min(320, room).toFixed(0)}px">${esc(x.text)}</span>` : ""));
      m.style.left = pct(gs);
      m.title = `${m_ss(gs)}  ${x.text}`;
      m.onclick = ev => { ev.stopPropagation(); jump(x.t, leadOf(cl)); };
      nl.appendChild(m);
    });
  }

  // the gold label column: what is measured, the switch, the value at the playhead (or under the pointer)
  function goldLabel(lab) {
    const youOK = goldYouOK(), v = goldKey() === "teamGoldDiff" ? "team" : "you";
    lab.innerHTML = `<div class="lbl">Gold lead <i class="ginfo" title="From the League client's match timeline, which has every player's gold once a minute; between minutes the line is straight and the number is interpolated (rounded to 10). A gold lead, not a win probability.">ⓘ</i></div>`
      + (youOK ? `<div class="gsw" role="group" aria-label="Which gold lead">
          <button type="button" data-v="team" class="${v === "team" ? "on" : ""}" title="Our team's gold minus theirs">Team</button>
          <button type="button" data-v="you" class="${v === "you" ? "on" : ""}" title="Your gold minus ${esc(G.opponent)}'s (${esc(G.oppRole)})">You</button></div>` : "")
      + `<div class="gval neu" id="goldVal">±0</div>`
      + (!youOK ? `<div class="gsub">team vs team</div>` : v === "you" ? `<div class="gsub">vs ${esc(G.opponent)}</div>` : "");
    lab.querySelectorAll(".gsw button").forEach(b => b.onclick = () => {
      if (S.goldView === b.dataset.v) return;
      S.goldView = b.dataset.v; pref("goldView", S.goldView);
      goldLabel(lab); const cv = $("#curve"); if (cv) drawCurve(cv);
    });
    calm(lab);
  }
  const niceStep = x => [500, 1000, 2000, 3000, 4000, 5000, 10000, 15000, 20000].find(s => s >= x) || 50000;
  const kGold = v => { const a = Math.abs(v); return (v > 0 ? "+" : v < 0 ? "−" : "") + (a >= 1000 ? (a / 1000).toFixed(a % 1000 ? 1 : 0) + "k" : a); };
  function drawCurve(cv) {
    if (!ser.length) return;
    const W = cv.clientWidth, H = cv.clientHeight, pad = CURVE.pad, key = goldKey(), team = key === "teamGoldDiff";
    const vals = ser.map(s => s[key]);
    // the scale fits this game (League of Graphs: zero sits near the top when one side led all game) with 10 % headroom;
    // each side keeps at least 18 px so "ahead" and "behind" are always there to read; gridlines every round step
    let hi = Math.max(0, ...vals) * 1.1, lo = Math.min(0, ...vals) * 1.1;
    if (hi - lo < 1000) { hi = Math.max(hi, 500); lo = Math.min(lo, -500); }
    const f = Math.min(0.45, 18 / Math.max(40, H - 2 * pad));
    if (hi / (hi - lo) < f) hi = f * -lo / (1 - f);
    if (-lo / (hi - lo) < f) lo = -f * hi / (1 - f);
    const step = niceStep(Math.max(hi, -lo) / Math.max(2.2, (H - 2 * pad) / 45));   // a gridline every ~45 px or more
    const y = v => pad + (hi - v) / (hi - lo) * (H - 2 * pad), z = y(0);
    const x = m => Math.min(W, m * 60 / DUR * W);
    Object.assign(CURVE, { W, H, y });
    const pts = ser.map(s => [x(s.min), y(s[key])]);
    if (pts[pts.length - 1][0] < W) pts.push([W, pts[pts.length - 1][1]]);
    const line = pts.map(([px, py], i) => `${i ? "L" : "M"}${px.toFixed(1)} ${py.toFixed(1)}`).join(" ");
    const area = `M0 ${z.toFixed(1)} ` + pts.map(([px, py]) => `L${px.toFixed(1)} ${py.toFixed(1)}`).join(" ") + ` L${W} ${z.toFixed(1)} Z`;
    let grid = "", labs = "";
    for (let m = 5; m * 60 <= DUR; m += 5) grid += `<line x1="${x(m)}" x2="${x(m)}" y1="0" y2="${H}" stroke="#211D2B" stroke-width="1"/>`;
    const who = team ? ["our team ahead", "their team ahead"] : ["you ahead", esc(G.opponent) + " ahead"];
    for (let v = Math.ceil(lo / step) * step; v <= hi; v += step) {
      if (!v) continue;
      const gy = y(v); if (gy < 3 || gy > H - 3) continue;
      grid += `<line x1="0" x2="${W}" y1="${gy.toFixed(1)}" y2="${gy.toFixed(1)}" stroke="#2A2538" stroke-width="1" stroke-dasharray="2 4"/>`;
      labs += `<span class="gax num ${v > 0 ? "good" : "bad"}" style="top:${(gy - 6).toFixed(0)}px">${kGold(v)}</span>`;
    }
    // who is ahead on each side, in the corners (ESPN puts each team at its edge of the chart)
    labs += `<span class="gax side good" style="top:3px">▲ ${who[0]}</span><span class="gax side bad" style="bottom:3px">▼ ${who[1]}</span>`;
    cv.innerHTML = `<svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">
      <defs><clipPath id="cAbove"><rect x="0" y="0" width="${W}" height="${Math.max(0, z)}"/></clipPath><clipPath id="cBelow"><rect x="0" y="${z}" width="${W}" height="${Math.max(0, H - z)}"/></clipPath></defs>
      ${grid}
      <path d="${area}" fill="rgba(76,195,138,.22)" clip-path="url(#cAbove)"/>
      <path d="${area}" fill="rgba(232,86,108,.2)" clip-path="url(#cBelow)"/>
      <line x1="0" x2="${W}" y1="${z.toFixed(1)}" y2="${z.toFixed(1)}" stroke="#6E6684" stroke-width="1"/>
      <path d="${line}" fill="none" stroke="#4CC38A" stroke-width="2" stroke-linejoin="round" clip-path="url(#cAbove)"/>
      <path d="${line}" fill="none" stroke="#E8566C" stroke-width="2" stroke-linejoin="round" clip-path="url(#cBelow)"/>
    </svg>
    ${labs}<span class="gax zero" style="top:${(z - 6).toFixed(0)}px">even</span>
    <i class="gdot" id="gdot"></i><span class="gtag" id="gtag"></span>`;
    if (!cv._scrub) { cv._scrub = true; laneScrub(cv); }
    readout(true);
  }
  function interp(gs, k) { const m = Math.max(0, gs / 60), a = Math.min(ser.length - 1, Math.floor(m)), b = Math.min(ser.length - 1, a + 1), f = m - a; const va = at(a, k), vb = at(b, k); return va + (vb - va) * Math.min(1, f); }
  // a ruler label under the playhead's or the pointer's time chip fades out instead of showing through half covered
  let tickLabs = [];
  // (pixel extents measured in rulerFit(); the playhead chip hangs right of the line near 0:00 and left of it near the end,
  // like updateCursor's bands; the pointer's chip is centred)
  function tickClear() {
    if (!tickLabs.length || !curW) return;
    const w = (chipW || 48) + RULER_GAP, x = gs => Math.max(0, Math.min(DUR, gs)) / DUR * curW;
    const a = x(gsOf(S.t)), A = a < 26 ? [a, a + w] : a > curW - 26 ? [a - w, a] : [a - w / 2, a + w / 2];
    const B = S.hoverGs == null ? null : [x(S.hoverGs) - w / 2, x(S.hoverGs) + w / 2];
    const hit = (el, z) => z && el._r > z[0] && el._l < z[1];
    tickLabs.forEach(el => { const hide = hit(el, A) || hit(el, B); if (el._h !== hide) { el._h = hide; el.style.opacity = hide ? "0" : ""; } });
  }
  function hoverTime() {                    // the time under the pointer over any lane: a line through all of them + a chip
    tickClear();
    const hv = $("#hv"); if (!hv) return;
    if (S.hoverGs == null) { if (hv.style.display !== "none") hv.style.display = "none"; return; }
    if (!curW) curW = hv.parentElement.clientWidth;
    hv.style.display = "block"; hv.style.transform = `translateX(${Math.round(Math.max(0, Math.min(DUR, S.hoverGs)) / DUR * curW)}px)`;
    const c = hv.firstChild, t = mmss(S.hoverGs); if (c.textContent !== t) c.textContent = t;
  }
  // the gold value at the pointer (while over the timeline) or else at the playhead: the label column's number, a dot on
  // the line, and while pointing a tag beside the dot. Rounded to 10 gold: between the minute frames it is interpolated.
  function readout(force) {
    hoverTime();
    if (!G || G.statless) return;
    const gv = $("#goldVal"); if (!gv) return;
    const hov = S.hoverGs != null, gs = Math.max(0, Math.min(DUR, hov ? S.hoverGs : gsOf(S.t))), key = goldKey();
    const raw = interp(gs, key), v = Math.round(raw / 10) * 10, txt = signed(v), c = cls(v);
    if (force || gv._t !== txt) { gv._t = txt; gv.textContent = txt; gv.className = "gval " + c; }
    const dot = $("#gdot"), tag = $("#gtag"); if (!dot || !CURVE.W) return;
    const px = Math.round(gs / DUR * CURVE.W), py = Math.round(CURVE.y(raw));
    const pos = `translate(${px}px, ${py}px)`;
    if (dot._p !== pos + c) { dot._p = pos + c; dot.style.transform = pos; dot.className = "gdot " + c; }
    if (hov) {
      const tc = "gtag on " + c + (px > CURVE.W - 90 ? " l" : "") + (py < 22 ? " dn" : "");
      if (tag._p !== pos + tc + txt) { tag._p = pos + tc + txt; tag.style.transform = pos; tag.className = tc; tag.textContent = txt; }
    } else if (tag._p) { tag._p = ""; tag.className = "gtag"; }
  }
  // Perf (audit wave 1, measured on Jason's PC): moving the playhead with `left` every frame at 165 Hz forced layout +
  // a repaint of the whole timeline (WebView2 GPU process ~125% of a core). Now: a compositor-only transform, written
  // only when the pixel or the text actually changes (about once a second at 1x).
  let curPx = -1, curTxt = "", curW = 0, curBand = null;
  function updateCursor(force) {
    if (!timelineShown()) return;            // full screen with the timeline folded away: nothing to move
    const c = $("#cursor"); if (!c) return;
    if (force || !curW) curW = c.parentElement.clientWidth;
    const gs = gsOf(S.t), px = Math.round(Math.max(0, Math.min(DUR, gs)) / DUR * curW), txt = mmss(gs);
    if (px !== curPx || force) {
      curPx = px; c.style.transform = `translateX(${px}px)`;
      const band = px < 26 ? "chip l" : px > curW - 26 ? "chip r" : "chip";   // at 0:00 the chip covered the label column
      if (band !== curBand || force) { curBand = band; $("#curChip").className = band; }
    }
    if (txt !== curTxt || force) { curTxt = txt; $("#curChip").textContent = txt; readout(); }
  }
  // A8: maximised = the viewport covers the work area (a few px of slack for the invisible borders). innerWidth/innerHeight,
  // not outerWidth: after an OS restore the resize event fires while outerWidth still reads the old size (real-window test:
  // ev 1920/1384, rAF 1920/1384, +100 ms 1384/1384), so the icon stuck on Restore. The viewport is already the new size, and
  // a second check ~150 ms later catches anything that still lags. The window is frameless, so viewport = window.
  let maxTimer = 0;
  function syncMax() {
    if (!REAL) return;
    const m = innerWidth >= screen.availWidth - 12 && innerHeight >= screen.availHeight - 12;
    if (m !== S.max) { S.max = m; titlebar(); }
    clearTimeout(maxTimer);
    maxTimer = setTimeout(() => { const m2 = innerWidth >= screen.availWidth - 12 && innerHeight >= screen.availHeight - 12; if (m2 !== S.max) { S.max = m2; titlebar(); } }, 150);
  }
  let clipRz = 0;
  addEventListener("resize", () => { syncMax(); curW = 0; SK.w = 0; if (S.view === "review" && G) { fitTransport(); rulerFit(); } updateCursor(true); seekPaint(true); if (CL.on) { cancelAnimationFrame(clipRz); clipRz = requestAnimationFrame(clipStrip); } });

  /* ================= SEEK BAR (fix wave 2) ================= */
  // Regimen's seek bar (games.py .seek, the player Jason used for months): a 6 px track right under the video with the
  // buffered and played parts, drag to scrub with live seeking, the time under the pointer, notes on the bar,
  // his kills/deaths and the objectives in a slim lane under it; a marker = jump with its lead-in. Compositor-cheap: the
  // played part and the knob move by transform, written only when their pixel changes. Spans the whole video.
  const SK = { w: 0, px: -1, sec: -1, played: null, knob: null };
  function span() {
    const v = VID(), lo = REAL ? 0 : OFF;
    const hi = REAL && v.duration && isFinite(v.duration) ? clipStart() + v.duration : DUR + OFF;
    return [lo, Math.max(lo + 1, hi)];
  }
  const spanPct = t => { const [lo, hi] = span(); return ((Math.max(lo, Math.min(hi, t)) - lo) / (hi - lo) * 100).toFixed(3) + "%"; };
  function seekbar() {
    const sk = $("#seek");
    sk.innerHTML = `<div class="sk-track"><i class="sk-buf"></i><i class="sk-played"></i></div><i class="sk-knob"></i><div class="sk-tip"></div>
      <div class="sk-clip" hidden><i class="skc-dim l"></i><i class="skc-dim r"></i><i class="skc-band"></i><b class="skh in" data-h="a" title="Clip start: drag to trim (I sets it at the playhead)"></b><b class="skh out" data-h="b" title="Clip end: drag to trim (O sets it at the playhead)"></b></div>`;
    SK.played = $(".sk-played", sk); SK.knob = $(".sk-knob", sk); SK.w = 0;
    seekMarks(); seekBuffered(); seekPaint(true); seekClipPaint();
  }
  function seekMarks() {
    const sk = $("#seek"); if (!sk || !G) return;
    sk.querySelectorAll(".sk-m, .sk-e").forEach(x => x.remove());
    const [lo, hi] = span(), inSpan = t => t >= lo && t <= hi;
    let html = "";
    // objectives first (drawn under kills and deaths), then his kills and deaths
    G.events.filter(e => e.kind === "objective" && inSpan(e.t)).forEach(e => {
      const side = objSide(e), lab = `${m_ss(e.game_s)}  ${e.label} · ${side === "unk" ? "taker unclear" : side === "ours" ? "our team" : "their team"}`;
      html += `<b class="sk-e obj" data-t="${e.t}" data-k="objective" data-l="${esc(lab)}" aria-label="${esc(lab)}" style="left:${spanPct(e.t)}">${ic(evKind(e), evColor(e), 10)}</b>`;
    });
    G.events.filter(e => ["kill", "death", "knock", "knocked"].includes(e.kind) && inSpan(e.t)).forEach(e => {
      const lab = `${m_ss(e.game_s)}  ${e.label}`;
      html += `<b class="sk-e ${e.kind}" data-t="${e.t}" data-k="${e.kind}" data-l="${esc(lab)}" aria-label="${esc(lab)}" style="left:${spanPct(e.t)}">${ic(e.kind, evColor(e), /knock/.test(e.kind) ? 10 : 12)}</b>`;
    });
    S.notes.filter(x => inSpan(x.t)).forEach(x => {
      const lab = `${m_ss(gsOf(x.t))}  ${x.text}`;
      html += `<b class="sk-m" data-t="${x.t}" data-k="note" data-l="${esc(lab)}" aria-label="${esc(lab)}" style="left:${spanPct(x.t)}"></b>`;
    });
    sk.insertAdjacentHTML("beforeend", html);
  }
  function seekPaint(force) {
    const sk = $("#seek"); if (!SK.played || !G) return;
    if (!SK.w || force) SK.w = sk.clientWidth;
    const [lo, hi] = span(), f = Math.max(0, Math.min(1, (S.t - lo) / (hi - lo))), px = Math.round(f * SK.w);
    if (px !== SK.px || force) { SK.px = px; SK.played.style.transform = `scaleX(${f.toFixed(5)})`; SK.knob.style.transform = `translateX(${px}px)`; }
    const sec = Math.floor(S.t);
    if (sec !== SK.sec || force) { SK.sec = sec; sk.setAttribute("aria-valuemax", String(Math.round(hi))); sk.setAttribute("aria-valuenow", String(sec)); sk.setAttribute("aria-valuetext", mmss(gsOf(S.t))); }
  }
  function seekBuffered() {
    const b = $("#seek .sk-buf"), v = VID(); if (!b) return;
    if (!REAL || !v.buffered || !v.buffered.length) { b.style.width = "0"; return; }
    const [lo, hi] = span(), t = v.currentTime;
    for (let i = 0; i < v.buffered.length; i++) {
      const a = v.buffered.start(i), z = v.buffered.end(i);
      if (a <= t + 0.5 && t <= z) { b.style.left = ((clipStart() + a - lo) / (hi - lo) * 100) + "%"; b.style.width = ((z - a) / (hi - lo) * 100) + "%"; return; }
    }
    b.style.width = "0";
  }
  function seekTip(ev, tOf) {
    const sk = $("#seek"), tip = $(".sk-tip", sk); if (!tip) return;
    const m = !SCR && ev.target.closest && ev.target.closest("[data-l]");
    const txt = m ? m.dataset.l : mmss(gsOf(SCR ? S.t : tOf(ev.clientX)));
    if (tip.textContent !== txt) { tip.textContent = txt; tip.classList.toggle("lbl", !!m); }
    sk.classList.add("tip-on");
    const r = sk.getBoundingClientRect(), half = tip.offsetWidth / 2;
    tip.style.transform = `translateX(${Math.max(half, Math.min(r.width - half, ev.clientX - r.left)) - half}px)`;
  }
  function seekInit() {
    const sk = $("#seek");
    const tOf = x => { const r = sk.getBoundingClientRect(), [lo, hi] = span(); return lo + Math.max(0, Math.min(1, (x - r.left) / r.width)) * (hi - lo); };
    sk.addEventListener("pointerdown", ev => {
      if (ev.button !== 0 || !G) return;
      const hd = CL.on && ev.target.closest(".skh"); if (hd) { startHandleDrag(ev, hd.dataset.h, sk, tOf); return; }
      const m = ev.target.closest("[data-t]");
      if (m) { ev.preventDefault(); pressMarker(ev, sk, tOf, e => seekTip(e, tOf), () => jump(+m.dataset.t, leadOf(m.dataset.k))); return; }
      startScrub(ev, sk, tOf, e => seekTip(e, tOf));
    });
    sk.addEventListener("pointermove", ev => { if (!SCR && G) seekTip(ev, tOf); });
    sk.addEventListener("contextmenu", ev => { const m = ev.target.closest(".sk-e[data-t]"); if (!m || !G) return; const e = G.events.find(x => Math.abs(x.t - +m.dataset.t) < 0.05); if (e) { ev.preventDefault(); clipEvent(e); } });
    sk.addEventListener("pointerleave", () => { if (!SCR) sk.classList.remove("tip-on"); });
    sk.addEventListener("keydown", ev => {
      const [lo, hi] = span(), k = ev.key;
      if (k === "Home") seek(lo); else if (k === "End") seek(hi - 0.5);
      else if (k === "PageUp") seek(S.t + 30); else if (k === "PageDown") seek(S.t - 30);
      else return;
      ev.preventDefault(); ev.stopPropagation();
    });
  }

  // Scrubbing (seek bar and timeline lanes): the video pauses while the pointer is down and plays on after if it was
  // playing (Regimen). The playhead, clock and bar follow the pointer at once; video.currentTime is written at most
  // once per finished seek and then on the next frame, always to the newest position, so a fast drag never queues seeks.
  let SCR = null, vsPend = null, vsBusy = 0;
  function pressMarker(ev, el, tOf, onMove, click) {
    const x0 = ev.clientX, y0 = ev.clientY, id = ev.pointerId;
    const off = () => { removeEventListener("pointermove", mv, true); removeEventListener("pointerup", up, true); removeEventListener("pointercancel", up, true); };
    const mv = e => {
      if (e.pointerId !== id || Math.hypot(e.clientX - x0, e.clientY - y0) <= 3) return;
      off(); S.hoverGs = null; startScrub(e, el, tOf, onMove);
      // the button under the pointer must not also "click" when the drag ends on it
      const stop = c => { c.stopPropagation(); }; el.addEventListener("click", stop, { capture: true, once: true }); setTimeout(() => el.removeEventListener("click", stop, true), 400);
    };
    const up = () => { off(); if (click) click(); };
    addEventListener("pointermove", mv, true); addEventListener("pointerup", up, true); addEventListener("pointercancel", up, true);
  }
  function startScrub(ev, el, tOf, onMove) {
    ev.preventDefault();
    if (el.id === "seek") el.focus({ preventScroll: true });   // preventDefault stops the click focusing it; Home / End / PageUp need the focus
    try { el.setPointerCapture(ev.pointerId); } catch (e) { /* synthetic event */ }
    const was = S.playing; if (was) togglePlay();
    SCR = { el, was };
    el.classList.add("dragging"); if (el.closest(".timeline")) $("#timeline").classList.add("dragging");
    const move = e => { scrubTo(tOf(e.clientX)); if (onMove) onMove(e); };
    const end = () => {
      el.removeEventListener("pointermove", move); el.removeEventListener("pointerup", end); el.removeEventListener("pointercancel", end);
      el.classList.remove("dragging"); $("#timeline").classList.remove("dragging");
      if (el.id === "seek" && !el.matches(":hover")) el.classList.remove("tip-on");
      SCR = null; vsPend = null;
      if (was) togglePlay(); else seek(S.t);
      savePos();
    };
    el.addEventListener("pointermove", move); el.addEventListener("pointerup", end); el.addEventListener("pointercancel", end);
    move(ev);
  }
  function scrubTo(t) {
    const [lo, hi] = span(); S.t = Math.max(lo, Math.min(hi, t)); S.jumpT = null;
    setPoster(); tick();
    vsPend = S.t;
    if (!vsBusy || performance.now() - vsBusy > 700) flushSeek();   // 700 ms: a seek that never reports back
  }
  function flushSeek() {
    const v = VID();
    if (vsPend == null) { vsBusy = 0; return; }
    if (v.readyState < 1) { vsBusy = 0; if (v.networkState === 3 || v.error) videoFailed(); return; }
    const off = vsPend - clipStart(); vsPend = null;
    if (off < 0 || !(off <= v.duration)) { vsBusy = 0; return; }
    vsBusy = performance.now();
    v.currentTime = off;
  }

  /* ================= RIGHT COLUMN ================= */
  function statlessLine() {
    const why = G.reason;
    if (why === "client-closed") return "Open the League client to load the stats for this game.";
    if (why === "not-found") return "The League client has no match data for this game.";
    if (why === "no-match-id") return "This recording has no match id, so there are no stats to load.";
    if (why === "no-me") return "Couldn't tell which player you were in this game's data.";
    if (why === "no-opponent") return "This game has no opposing team (Practice Tool or custom).";
    return "No stats for this game yet.";
  }
  function gameHead() {
    calm($("#gameHead"));
    if (G.fortnite) {
      const f = G.fn, n = (v, l, c) => `<div><div class="v ${c || ""}">${v}</div><div class="l">${l}</div></div>`;
      $("#gameHead").innerHTML = `
        <div class="eyebrow"><span>Fortnite</span><span class="sep">·</span><span>${f.placement ? "Placed #" + f.placement : "Match"}</span><span class="eb-date">${dateShort(G.date)}</span>${keepHTML()}</div>
        <div class="gh-main"><div class="gh-ch">${fnIcon(48)}</div><div class="gh-names"><div class="n">Fortnite</div><div class="gh-sub">${m_ss(DUR)} recording</div></div>
          <div class="gh-nums">${f.placement ? n("#" + f.placement, "Place") : ""}${f.elims ? n(f.kills, f.kills === 1 ? "Elim" : "Elims", "") : ""}${n(f.deaths.length, f.deaths.length === 1 ? "Death" : "Deaths", f.deaths.length ? "bad" : "")}</div></div>`;
      keepWire();
      return;
    }
    if (G.statless) {
      $("#gameHead").innerHTML = `
        <div class="eyebrow">${G.queue ? `<span>${esc(G.queue)}</span>` : ""}<span class="eb-date">${dateShort(G.date)}</span>${keepHTML()}</div>
        <div class="gh-main"><div class="gh-ch">${IMG(G.championIcon, 'class="c"')}</div><div class="gh-names"><div class="n">${esc(G.champion)}</div><div class="gh-sub">${m_ss(DUR)} recording</div></div></div>`;
      keepWire();
      return;
    }
    const res = G.result === "Victory" ? "good" : "bad", k = G.glance.kda;
    $("#gameHead").innerHTML = `
      <div class="eyebrow"><span class="res ${res}">${G.result}</span><span class="sep">·</span><span>${esc(G.queue)}</span><span class="eb-date">${dateShort(G.date)}</span>${keepHTML()}</div>
      <div class="gh-main">
        <div class="gh-ch">${IMG(ME.championIcon, 'class="c"')}<span class="lvl">${ME.level}</span></div>
        <div class="gh-names"><div class="n">${esc(G.champion)}</div>
          <div class="vs">vs ${IMG(OPP.championIcon)} ${esc(G.opponent)}</div>
          <div class="gh-sub"><span>${G.side} side${G.role ? " " + G.role.toLowerCase() : ""}</span><span>· patch ${esc(G.patch)}</span></div></div>
        <div class="gh-nums">
          <div><div class="v">${k[0]}<span class="s">/</span><span class="bad">${k[1]}</span><span class="s">/</span>${k[2]}</div><div class="l">K / D / A</div></div>
          <div><div class="v">${G.glance.csPerMin.toFixed(2)}</div><div class="l">CS / min</div></div>
        </div>
      </div>`;
    keepWire();
  }
  // Keep in the review header acts on the OPEN game (break-it #6: the library's hidden button acted on its selected row)
  const openRow = () => lib.find(x => x.id === S.openId) || null;
  function keepHTML() {
    const row = openRow(); if (!row) return "";
    return `<button class="btn sm gh-keep ${row.kept ? "on" : "ghost"}" id="ghKeep" title="${row.kept ? "Kept: never deleted automatically. Click to un-keep." : "Keep this game: never deleted automatically"}">${ic("star", row.kept ? COL.mark : "#A8A1B8", 12)}${row.kept ? "Kept" : "Keep"}</button>`;
  }
  function keepWire() { const b = $("#ghKeep"); if (b) b.onclick = () => toggleKeep(openRow(), b); }

  const TABS = [["glance", "Glance"], ["fight", "Fighting"], ["econ", "Economy"], ["vision", "Vision"], ["obj", "Objectives"], ["board", "Scoreboard"]];
  function tabs() {
    const n = $("#tabs"), fi = focusIdx(n); n.innerHTML = ""; calm(n);
    n.style.display = G.statless ? "none" : "";
    if (G.statless) return;
    TABS.forEach(([id, label]) => { const b = h("button", "tab" + (S.tab === id ? " on" : ""), label); b.onclick = () => { S.tab = id; tabs(); tabBody(); }; n.appendChild(b); });
    focusBack(n, fi);
  }
  function tabBody() {
    const b = $("#tabBody"), same = b.dataset.tab === S.tab && b.dataset.game === String(G.id), keep = b.scrollTop;
    b.innerHTML = ""; b.dataset.tab = S.tab; b.dataset.game = String(G.id);
    if (G.fortnite) {
      b.innerHTML = fnGlanceHTML(G.fn, G.events);
      b.querySelectorAll("[data-t]").forEach(el => el.onclick = () => jump(+el.dataset.t, leadOf(el.dataset.k)));
      return;
    }
    if (G.statless) return statlessPanel(b);
    ({ glance, fight, econ, vision, obj: objectives, board })[S.tab](b);
    b.querySelectorAll("[data-t]").forEach(el => el.onclick = () => jump(+el.dataset.t, 6));
    b.scrollTop = same ? keep : 0;
    if (!same) { b.classList.remove("enter"); void b.offsetWidth; b.classList.add("enter"); }
  }
  function statlessPanel(b) {
    const s = h("section", "sec nostat");
    s.innerHTML = `<h4>Stats</h4><p>${statlessLine()}</p>
      <p class="na">The video, your notes and clips work without stats.${G.reason === "client-closed" ? " Stats come from the League client's own match history, saved once it has them." : ""}</p>
      ${REAL && G.reason === "client-closed" ? `<button class="btn ghost sm" id="retryStats">Try again</button>` : ""}`;
    b.appendChild(s);
    const r = $("#retryStats", s);
    if (r) r.onclick = async () => {
      delete VM[G.id]; r.disabled = true; r.textContent = "Asking the League client…";
      await openGame(G.id, S.t);
      if (G && G.statless && S.view === "review") toast("Still no stats: " + statlessLine(), true);   // A6: say that it asked and failed
    };
  }

  function objBlock(only) {
    const o = G.glance.objectives;
    const heraldEv = G.events.find(e => e.monster === "RIFTHERALD");
    const rows = [["HORDE", "Voidgrubs", o.grubs], ["DRAGON", "Dragons", o.dragons], ["BARON_NASHOR", "Baron", o.baron], ["building", "Towers", o.towers], ["RIFTHERALD", "Herald", o.herald]]
      .filter(r => !only || only.includes(r[0]));
    return `<div class="obl">${rows.map(([gk, name, d]) => {
      const v = gk === "RIFTHERALD" ? "neu" : cls(d.ours - d.theirs);
      let mine;
      if (gk === "RIFTHERALD") mine = heraldEv && heraldEv.ours == null ? `<span class="neu">one at ${m_ss(heraldEv.game_s)}, taker unclear</span>` : d.ours + d.theirs ? `you in <b class="${d.mine ? "neu" : "bad"}">${d.mine} of ${d.ours + d.theirs}</b>` : "—";
      else if (d.mine == null) mine = `<span class="neu">team stat</span>`;
      else if (!d.ours && !d.theirs) mine = "—";
      else mine = `you in <b class="${d.mine === d.ours + d.theirs ? "good" : d.mine ? "neu" : "bad"}">${d.mine} of ${d.ours + d.theirs}</b>`;
      return `<div class="ob">${ic(gk, v === "good" ? COL.ours : v === "bad" ? COL.theirs : COL.neu, 16)}<span class="nm">${name}</span><span class="sc ${v}">${d.ours}<span class="x">–</span>${d.theirs}</span><span class="me">${mine}</span></div>`;
    }).join("")}</div>`;
  }

  /* the three Glance blocks: the Glance tab and the library's "at a glance" use the same ones */
  // A17: each time label sits under its own skull; labels that would touch stack onto a second / third row (assumes the strip is ~320 px wide)
  function deathLabels() {
    const W = 320, cw = 38, ends = [];
    const out = deaths.map(d => {
      const x = Math.max(cw / 2, Math.min(W - cw / 2, Math.min(DUR, d.game_s) / DUR * W));
      let r = ends.findIndex(e => x - cw / 2 >= e); if (r < 0) { r = ends.length; ends.push(0); }
      ends[r] = x + cw / 2 + 2;
      return `<button class="tchip dl" style="left:${(x / W * 100).toFixed(2)}%;top:${r * 24}px" data-t="${d.t - 2}" title="${esc(d.label)}">${m_ss(d.game_s)}</button>`;
    }).join("");
    return `<div class="dlab" style="height:${Math.max(1, ends.length) * 24}px">${out}</div>`;
  }
  // rift = false (ARAM, Arena, Practice Tool): the count isn't judged red and the 14:00 split (Rift plates) becomes a rate
  function deathsSec(rift = true) {
    const gl = G.glance, s1 = h("section", "sec");
    s1.innerHTML = `<h4>Deaths <span>click a time to jump</span></h4>
      <div class="dz"><span class="big ${rift ? "bad" : ""}">${gl.deaths.total}</span><div class="dz-r">
        <div class="dz-split">${rift ? `<b>${gl.deaths.before14}</b> before 14:00 <span class="sep">·</span> <b>${after14}</b> after <span class="sep">·</span> ${after14Rate.toFixed(1)} per 10 min after`
          : `<b>${(gl.deaths.total / Math.max(1, DUR / 600)).toFixed(1)}</b> per 10 min`}</div>
        <div class="strip"><span class="half" style="left:${pct(840)}"></span>${deaths.map(d => `<span class="sk" style="left:${pct(d.game_s)}" data-t="${d.t - 2}" title="${m_ss(d.game_s)} ${esc(d.label)}">${ic("death", COL.bad, 13)}</span>`).join("")}</div>
        ${deathLabels()}
      </div></div>`;
    return s1;
  }
  function leadSec() {
    const v = G.glance.vsOpp, f10m = fp(10, ME.id), f10o = fp(10, OPP.id);
    const cell = (d, raw) => `<td><span class="dv ${cls(d)}">${signed(d)}</span><span class="raw">${raw}</span></td>`;
    const s2 = h("section", "sec");
    s2.innerHTML = `<h4>Lead vs ${esc(G.opponent)} <span>${esc(G.oppRole || "opposing jungler")}</span></h4>
      <table class="lead"><tr><th></th><th>at 10:00</th><th>at 15:00</th></tr>
        <tr><td class="k">CS</td>${cell(at(10, "csDiffVsOpp"), `${v.cs10[0]} v ${v.cs10[1]}`)}${cell(v.cs15[0] - v.cs15[1], `${v.cs15[0]} v ${v.cs15[1]}`)}</tr>
        <tr><td class="k">Gold</td>${cell(f10m.gold - f10o.gold, `${k1(f10m.gold)} v ${k1(f10o.gold)}`)}${cell(v.gold15[0] - v.gold15[1], `${k1(v.gold15[0])} v ${k1(v.gold15[1])}`)}</tr>
        <tr><td class="k">XP</td>${cell(at(10, "xpDiffVsOpp"), `lvl ${f10m.level} v ${f10o.level}`)}${cell(v.xp15[0] - v.xp15[1], `${k1(v.xp15[0])} v ${k1(v.xp15[1])}`)}</tr></table>`;
    return s2;
  }
  function objSec(only) { return h("section", "sec", `<h4>Objectives <span>ours – theirs${only ? "" : " · were you there"}</span></h4>` + objBlock(only)); }
  // the blocks that mean something in the game's queue (wave 3): ARAM = deaths + towers, Arena / Practice Tool = deaths
  function glanceSecs(g) {
    const m = modeOf(g);
    return laneGame(g) ? [deathsSec(), leadSec(), objSec()] : m === "aram" ? [deathsSec(false), objSec(["building"])] : [deathsSec(false)];
  }
  function glance(b) { glanceSecs(G).forEach(sec => b.appendChild(sec)); }

  function cmpBlock(rows, names) {
    const [la, lb] = names || ["You", G.opponent];
    let s = `<div class="cmp-head"><span class="me">${IMG(ME.championIcon)}${esc(la)}</span><span></span><span class="op">${esc(lb)}${IMG(OPP.championIcon)}</span></div>`;
    rows.forEach(([lab, a, b, fmt, lowerBetter, neutral]) => {
      const mx = Math.max(a, b) || 1, better = neutral ? 0 : (lowerBetter ? b - a : a - b);
      const ca = neutral ? "var(--neu)" : better > 0 ? "var(--good)" : better < 0 ? "var(--bad)" : "var(--neu)";
      s += `<div class="cmp"><span class="side-l"><b class="${better >= 0 ? "w" : "l"}">${fmt(a)}</b><span class="hb"><i style="width:${a / mx * 100}%;background:${ca}"></i></span></span>
        <span class="lab">${lab}</span>
        <span class="side-r"><span class="hb"><i style="width:${b / mx * 100}%;background:#4a4360"></i></span><b class="${better <= 0 ? "w" : "l"}">${fmt(b)}</b></span></div>`;
    });
    return s;
  }
  const n0 = v => Math.round(v).toLocaleString("en-US");
  const n1 = v => (+v).toFixed(1);
  const n2 = v => (+v).toFixed(2);
  const perMin = v => v / (DUR / 60);

  function evRow(e) {
    const isObj = e.kind === "objective" || e.kind === "building";
    const r = h("div", "ev " + (isObj ? objSide(e) : e.kind));
    const ch = evChamp(e);
    r.innerHTML = `<span class="tc">${m_ss(e.game_s)}</span><span class="gl">${ic(evKind(e), evColor(e), 15)}</span>
      <span>${evText(e)}</span>${!isObj && ICON[ch] ? IMG(ICON[ch]) : "<span></span>"}<button class="evclip" type="button" title="Clip this: 15 s before to 5 s after" aria-label="Clip this">${UIC.scissors(13)}</button>`;
    r.onclick = () => jump(e.t, leadOf(e.kind)); kbRow(r);
    r.querySelector(".evclip").onclick = ev => { ev.stopPropagation(); clipEvent(e); };
    r.addEventListener("contextmenu", ev => { ev.preventDefault(); clipEvent(e); });
    return r;
  }
  function eventList(filter) {
    const box = h("div", "evl"); let lastM = -1;
    G.events.filter(filter).forEach(e => {
      const m = Math.floor(e.game_s / 60);
      if (lastM >= 0 && m - lastM > 1) box.appendChild(h("div", "ev minute", `${mmss(lastM * 60 + 60)} – ${mmss(m * 60)} · nothing`));
      lastM = m; box.appendChild(evRow(e));
    });
    return box;
  }

  function fight(b) {
    const s1 = h("section", "sec");
    s1.innerHTML = `<h4>You vs ${esc(G.opponent)} <span>end of game</span></h4>` + cmpBlock([
      ["Kills", ME.k, OPP.k, n0], ["Deaths", ME.d, OPP.d, n0, true], ["Assists", ME.a, OPP.a, n0],
      ["KP %", ME.kp, OPP.kp, n0, false, true], ["Dmg / min", ME.damagePerMin, OPP.damagePerMin, n0],
      ["Dmg taken", ME.damageTaken, OPP.damageTaken, k1, false, true], ["CC sec", ME.ccSeconds, OPP.ccSeconds, n0]]);
    b.appendChild(s1);
    const s2 = h("section", "sec");
    s2.innerHTML = `<h4>Kills and deaths</h4><div class="na" style="margin:-3px 0 8px">${deathsOwnHalf} of ${deaths.length} deaths on your half · ${deathsAfterKill} within 90 s of your kill</div>`;
    s2.appendChild(eventList(e => ["kill", "death", "assist"].includes(e.kind)));
    b.appendChild(s2);
  }

  function econ(b) {
    const gl = G.glance, sh = gl.share, fc = gl.firstClear;
    const s0 = h("section", "sec");
    const sbar = v => `<span class="bar"><i style="width:${Math.min(100, v / 40 * 100)}%;background:${v > 20 ? "var(--good)" : "var(--neu)"}"></i><span class="even" style="left:50%"></span></span>`;
    s0.innerHTML = `<h4>Share of your team <span>tick = even split (20%)</span></h4>
      <div class="share"><span class="k">Gold</span>${sbar(sh.gold)}<span class="v">${sh.gold}%</span><span class="r">${ord(goldRank)} of 5</span>
        <span class="k">Damage</span>${sbar(sh.damage)}<span class="v">${sh.damage}%</span><span class="r">${ord(dmgRank)} of 5</span></div>`;
    b.appendChild(s0);
    const s1 = h("section", "sec");
    const step = m => { const a = at(m, "jungleCs"), o = at(m, "oppJungleCs"), d = a - o; return `<div><div class="at">${m}:00</div><div class="vv">${a}<small>v ${o}</small></div><div class="dd ${cls(d)}">${signed(d)}</div></div>`; };
    s1.innerHTML = `<h4>Full clear by 3:00 <span>jungle CS, you v ${esc(G.opponent)}</span></h4>
      <div class="fc"><span class="fcv ${fc.fullClearBy3 ? "good" : "bad"}">${fc.fullClearBy3 ? ic("check", COL.good, 18) + "Yes" : "No"}</span><span class="na">${fc.jungleCsAt3} jungle CS at 3:00 (24 = full clear)</span></div>
      <div class="steps">${[3, 5, 8, 10].map(step).join("")}</div>`;
    b.appendChild(s1);
    const s2 = h("section", "sec");
    s2.innerHTML = `<h4>You vs ${esc(G.opponent)} <span>end of game</span></h4>` + cmpBlock([
      ["Gold", ME.gold, OPP.gold, k1], ["Gold / min", perMin(ME.gold), perMin(OPP.gold), n0],
      ["CS / min", ME.csPerMin, OPP.csPerMin, n1], ["Dmg / min", ME.damagePerMin, OPP.damagePerMin, n0]]);
    b.appendChild(s2);
    const s3 = h("section", "sec");
    const W = 440, H = 80, mx = Math.max(1, ...ser.map(s => Math.max(s.jungleCs, s.oppJungleCs))) * 1.08;
    const xx = m => m / Math.max(1, ser.length - 1) * W, yy = v => H - 5 - v / mx * (H - 10);
    const path = k => ser.map((s, i) => `${i ? "L" : "M"}${xx(s.min).toFixed(1)} ${yy(s[k]).toFixed(1)}`).join(" ");
    const stalls = []; let st = null;
    ser.forEach((s, i) => { if (i < 4) return; if (s.jungleCs === ser[i - 1].jungleCs) { if (!st) st = [i - 1, i]; else st[1] = i; } else if (st) { stalls.push(st); st = null; } });
    if (st) stalls.push(st);
    s3.innerHTML = `<h4>Jungle CS by minute <span>red band = no jungle CS gained</span></h4>
      <div class="mini-chart"><svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">${stalls.map(([a, z]) => `<rect x="${xx(a)}" y="0" width="${xx(z) - xx(a)}" height="${H}" fill="rgba(232,86,108,.12)"/>`).join("")}
        <path d="${path("oppJungleCs")}" fill="none" stroke="#6b6380" stroke-width="1.5" stroke-dasharray="3 3"/><path d="${path("jungleCs")}" fill="none" stroke="#C2B6EC" stroke-width="2"/></svg></div>
      <div class="legend"><span><i style="background:var(--p-lt)"></i>You ${ser[ser.length - 1].jungleCs}</span><span><i style="background:#6b6380"></i>${esc(G.opponent)} ${ser[ser.length - 1].oppJungleCs}</span></div>
      <div class="chips ranges" style="margin-top:8px">${stalls.map(([a, z]) => `<button class="tchip" data-t="${a * 60 + OFF}">${a}:00–${z}:00</button>`).join("")}</div>
      <div class="na" style="margin-top:8px">Not in the game data: item purchase times and recalls. Gold is sampled once a minute.</div>`;
    b.appendChild(s3);
  }

  function vision(b) {
    const s1 = h("section", "sec");
    s1.innerHTML = `<h4>You vs ${esc(G.opponent)} <span>end of game</span></h4>` + cmpBlock([
      ["Vision score", ME.vision, OPP.vision, n0], ["Per min", perMin(ME.vision), perMin(OPP.vision), n2],
      ["Wards placed", ME.wardsPlaced, OPP.wardsPlaced, n0], ["Wards killed", ME.wardsKilled, OPP.wardsKilled, n0],
      ["Control wards", ME.controlWards, OPP.controlWards, n0]]);
    b.appendChild(s1);
    const s2 = h("section", "sec");
    s2.innerHTML = `<h4>Team vision <span>sum of 5</span></h4>` + cmpBlock([
      ["Vision", sum(myTeam, "vision"), sum(theirTeam, "vision"), n0], ["Wards placed", sum(myTeam, "wardsPlaced"), sum(theirTeam, "wardsPlaced"), n0],
      ["Control", sum(myTeam, "controlWards"), sum(theirTeam, "controlWards"), n0]], ["Your team", "Their team"]);
    b.appendChild(s2);
    b.appendChild(h("section", "sec", `<div class="na">Not in the game data: where and when wards were placed.</div>`));
  }

  function objectives(b) {
    b.appendChild(objSec());
    const s1 = h("section", "sec");
    s1.innerHTML = cmpBlock([["Obj. damage", ME.objectiveDamage, OPP.objectiveDamage, k1]]);
    b.appendChild(s1);
    const s2 = h("section", "sec");
    s2.innerHTML = `<h4>Objectives and buildings by time</h4>`;
    s2.appendChild(eventList(e => e.kind === "objective" || e.kind === "building"));
    b.appendChild(s2);
  }

  function board(b) {
    const m = cursorMin(), fr = frameAt(m);
    const by = Object.fromEntries(fr.players.map(p => [p.id, p]));
    const gA = myTeam.reduce((a, p) => a + by[p.id].gold, 0), gB = theirTeam.reduce((a, p) => a + by[p.id].gold, 0);
    const s1 = h("section", "sec");
    let rows = "";
    for (let i = 0; i < Math.max(myTeam.length, theirTeam.length); i++) {
      const a = myTeam[i], z = theirTeam[i];
      if (!a || !z) continue;
      const fa = by[a.id], fz = by[z.id], dg = fa.gold - fz.gold;
      rows += `<div class="v5${a.me ? " mine" : ""}">${IMG(a.championIcon, `class="${a.me ? "me" : ""}" title="${esc(a.champion)}"`)}<span class="lv">${fa.level}</span>
        <span class="gv">${k1(fa.gold)}<small>${fa.cs} cs</small></span><span class="d ${cls(dg)}">${sk(dg)}</span>
        <span class="gv r">${k1(fz.gold)}<small>${fz.cs} cs</small></span><span class="lv">${fz.level}</span>${IMG(z.championIcon, `class="${z.oppJungler ? "opp" : ""}" title="${esc(z.champion)}"`)}</div>`;
    }
    const mySide = (G.side || "Blue").toUpperCase(), theirSide = mySide === "BLUE" ? "RED" : "BLUE";
    s1.innerHTML = `<h4>At ${m}:00 <span>cursor ${mmss(gsOf(S.t))} · frames are once a minute</span></h4>
      <div class="v5 head"><span class="l" style="color:var(--ours)">${mySide} · YOUR TEAM</span><span class="c">Gold Δ</span><span class="r" style="color:var(--theirs)">${theirSide} · ENEMY</span></div>${rows}
      <div class="v5 tot"><span class="tn">Total</span><span class="tl">${k1(gA)}</span><span class="d ${cls(gA - gB)}">${sk(gA - gB)}</span><span class="tr">${k1(gB)}</span></div>`;
    b.appendChild(s1);
    const pm = by[ME.id], po = by[OPP.id], xd = at(m, "xpDiffVsOpp");
    const s2 = h("section", "sec");
    s2.innerHTML = `<h4>${esc(G.champion)} vs ${esc(G.opponent)} at ${m}:00 <span>XP <b class="${cls(xd)}">${sk(xd)}</b></span></h4>` +
      cmpBlock([["Gold", pm.gold, po.gold, k1], ["CS", pm.cs, po.cs, n0], ["Level", pm.level, po.level, n0]]);
    b.appendChild(s2);
    const s3 = h("section", "sec");
    const other = G.side === "Blue" ? "Red" : "Blue";
    const row = p => `<tr class="${p.me ? "me" : ""}${p.oppJungler ? " opp" : ""}"><td class="pl"><div>${IMG(p.championIcon)}<span>${esc(p.champion)}</span></div></td><td>${p.k}/${p.d}/${p.a}</td><td>${p.cs}</td><td>${k1(p.damage)}</td><td><div class="items">${p.items.map(i => i ? IMG(i) : "<i></i>").join("")}</div></td></tr>`;
    s3.innerHTML = `<h4>End of game <span>no purchase times are saved</span></h4><table class="sb"><tr><th>Champion</th><th>KDA</th><th>CS</th><th>Dmg</th><th>Items</th></tr>
      <tr class="team-row"><td colspan="5" style="color:var(--ours)">${G.side} · your team</td></tr>${myTeam.map(row).join("")}
      <tr class="team-row"><td colspan="5" style="color:var(--theirs)">${other}</td></tr>${theirTeam.map(row).join("")}</table>`;
    b.appendChild(s3);
  }

  /* ================= NOTES (a column at the bottom of the right panel, in both modes) ================= */
  let delArm = null;
  function notes() {
    const n = $("#notes"); n.innerHTML = ""; calm(n);
    const hd = h("div", "notes-hd", `<span class="lbl-caps">Notes</span>
      <span class="c">${S.notes.length} note${S.notes.length === 1 ? "" : "s"}</span>`);
    const add = h("button", "btn pri sm", `+ Note<kbd>N</kbd>`);
    add.title = "Add a note at the cursor (N): the video pauses; Enter saves and plays on, Esc cancels";
    add.onclick = () => startNote(); hd.appendChild(add); n.appendChild(hd);
    const list = h("div", "nlist");
    const items = S.notes.map(x => ({ ...x, kind: "note" }));
    if (S.editing && S.editing.id == null) items.push({ t: S.editing.t, kind: "edit" });
    if (!items.length) list.appendChild(h("div", "nempty", `No notes yet. Press <kbd>N</kbd> to write one at the cursor.`));
    items.sort((a, b) => a.t - b.t).forEach(it => {
      const editing = it.kind === "edit" || (it.kind === "note" && S.editing && S.editing.id === it.id);
      const r = h("div", "nrow " + (editing ? "edit" : it.kind));
      if (editing) {
        r.innerHTML = `<span class="ic">${ic("note", COL.note, 12)}</span><span class="tc">${m_ss(gsOf(it.t))}</span><input placeholder="What happened? Enter saves, Esc cancels" maxlength="2000">`;
        const inp = r.querySelector("input");
        inp.value = S.editing.draft != null ? S.editing.draft : it.kind === "note" ? it.text : "";
        let busy = false;
        inp.oninput = () => { if (S.editing) S.editing.draft = inp.value; };
        inp.onkeydown = async ev => {
          ev.stopPropagation();
          if (ev.key === "Escape") { endNote(true); return; }
          if (ev.key !== "Enter" || busy) return;
          const text = inp.value.trim();
          if (!text) {
            if (it.kind === "note") { toast("A note can't be empty. To remove it, use the red × on the note; Esc keeps the old text.", true); return; }
            toast("Nothing typed yet: write what happened, then Enter (Esc cancels)", true); return;
          }
          busy = true;
          const ok = it.kind === "note" ? await editNote(it.id, text) : await addNote(it.t, text);
          busy = false;
          if (ok) { notesTimeline(); endNote(true); }
        };
        const caret = S.editing.caret;
        setTimeout(() => { inp.focus(); const c = caret != null ? Math.min(caret, inp.value.length) : inp.value.length; inp.setSelectionRange(c, c); }, 0);
      } else {
        r.innerHTML = `<span class="ic">${ic("note", COL.note, 12)}</span><span class="tc">${m_ss(gsOf(it.t))}</span><span class="tx">${esc(it.text)}</span>
          <span class="nact"><button class="ne" title="Edit">${ic("edit", "#C2B6EC", 12)}</button><button class="nd" title="Delete">${ic("del", "#E8566C", 12)}</button></span>`;
        r.title = it.text + "\n\nClick = jump there · double-click = edit";
        // single click jumps (after a beat, so a double-click edits instead of jumping twice)
        let ct = null;
        r.onclick = ev => { if (ev.detail > 1) return; clearTimeout(ct); ct = setTimeout(() => jump(it.t, 3), 230); };
        r.ondblclick = ev => {
          clearTimeout(ct);
          if (ev.target.closest(".nact")) return;
          let caret = null;                                 // put the caret where he double-clicked
          const tx = r.querySelector(".tx"), rg = document.caretRangeFromPoint && document.caretRangeFromPoint(ev.clientX, ev.clientY);
          if (rg && tx.contains(rg.startContainer)) caret = rg.startOffset;
          editExisting(it, caret);
        };
        r.querySelector(".ne").onclick = ev => { ev.stopPropagation(); editExisting(it, null); };
        const del = r.querySelector(".nd");
        del.ondblclick = ev => ev.stopPropagation();
        del.onclick = async ev => {
          ev.stopPropagation();
          if (delArm !== it.id) { delArm = it.id; del.classList.add("arm"); del.innerHTML = "Delete?"; setTimeout(() => { if (delArm === it.id) { delArm = null; notes(); } }, 3000); return; }
          delArm = null;
          if (await deleteNote(it.id)) { notes(); notesTimeline(); }
        };
      }
      r.dataset.t = it.t;
      if (!editing) kbRow(r);
      list.appendChild(r);
    });
    n.appendChild(list);
    lastNoteKey = null; markCurrentNote();
  }
  function notesTimeline() {
    const nl = $("#notesLane");
    if (nl) notesLane(nl, (cl, inner, gs, title, t) => { const m = h("button", "mk " + cl, inner); m.style.left = pct(gs); m.title = title; m.onclick = ev => { ev.stopPropagation(); jump(t, leadOf(cl)); }; return m; });
    seekMarks();
    const row = lib.find(x => x.id === G.id); if (row) row.notes = S.notes.length;
  }
  // an open note with typed text is never replaced by a second N / + Note / edit (break-it #1): focus it instead
  function draftOpen() {
    const inp = $("#notes .nrow.edit input"); if (!S.editing || !inp) return false;
    const orig = S.editing.id == null ? "" : ((S.notes.find(x => x.id === S.editing.id) || {}).text || "");
    if (inp.value.trim() && inp.value !== orig) { inp.focus(); toast("Finish the open note first: Enter saves it, Esc cancels it"); return true; }
    return false;
  }
  function pauseForNote() { if (!S.editing) S.resume = S.playing; if (S.playing) togglePlay(); }   // N pauses (Regimen)
  function startNote(t) {
    if (draftOpen()) return;
    if (typeof t !== "number" && S.jumpT != null && S.t >= S.jumpT - S.jumpLead - 1 && S.t <= S.jumpT + 2) t = S.jumpT;   // A5: the note belongs to the moment jumped to, not to the cursor in its lead-in
    pauseForNote();
    S.editing = { id: null, t: Math.round((typeof t === "number" ? t : S.t) * 10) / 10 }; notes();
  }
  function editExisting(it, caret) { if (draftOpen()) return; pauseForNote(); S.editing = { id: it.id, t: it.t, caret }; notes(); }
  function endNote(resume) {                                  // Enter saves and plays on; Esc cancels and plays on
    const go = resume && S.resume; S.editing = null; S.resume = false; notes();
    if (go && !S.playing) togglePlay();
  }
  // a note changed or deleted elsewhere: read the list again instead of leaving a row that can never be fixed (break-it #3)
  async function refreshNotes() {
    if (!REAL || !G) return;
    let list; try { list = await API.get("notes/" + enc(G.id)); } catch (e) { return; }
    S.notes = G.notes = (list || []).map(n => ({ id: n.id, t: +n.t, text: n.text }));
    if (S.editing && S.editing.id != null && !S.notes.some(x => x.id === S.editing.id)) S.editing = null;
    notes(); notesTimeline();
  }
  let lastNoteKey = null;
  function markCurrentNote() {
    const key = Math.floor(S.t); if (key === lastNoteKey) return; lastNoteKey = key; // once a second, not every frame
    document.querySelectorAll(".nrow").forEach(r => r.classList.toggle("cur", Math.abs(+r.dataset.t - S.t) < 4));
  }
  async function addNote(t, text) {
    if (!REAL) { S.notes.push({ id: "local-" + Date.now(), t, text }); return true; }
    try { const n = await API.call("POST", "notes/" + enc(G.id), { t, text }); S.notes.push({ id: n.id, t: +n.t, text: n.text }); return true; }
    catch (e) { toast("Couldn't save the note: " + netMsg(e), true); return false; }
  }
  async function editNote(id, text) {
    const n = S.notes.find(x => x.id === id); if (!n) return false;
    if (REAL) {
      try { await API.call("PUT", `notes/${enc(G.id)}/${enc(id)}`, { text }); }
      catch (e) {
        if (e.status === 404) {                             // gone elsewhere: keep the text as a new note at the same time
          toast("That note was deleted elsewhere. Your text is kept: Enter saves it as a new note.", true);
          const keep = { id: null, t: n.t, draft: text }; await refreshNotes(); S.editing = keep; notes(); return false;
        }
        toast("Couldn't save the note: " + netMsg(e), true); return false;
      }
    }
    n.text = text; return true;
  }
  async function deleteNote(id) {
    if (REAL) {
      try { await API.call("DELETE", `notes/${enc(G.id)}/${enc(id)}`); }
      catch (e) {
        if (e.status === 404) { toast("That note was already deleted: the list is read again"); await refreshNotes(); return false; }
        toast("Couldn't delete the note: " + netMsg(e), true); return false;
      }
    }
    const i = S.notes.findIndex(x => x.id === id); if (i >= 0) S.notes.splice(i, 1); return true;
  }
  const netMsg = e => { const m = String(e && e.message || e); const c = m.match(/^HTTP (\d+)/);
    return /failed to fetch|networkerror|load failed/i.test(m) ? "rift-review isn't answering (close and reopen it)" : c ? `rift-review answered with an error (${c[1]}); try again` : m; };

  /* ================= VIDEO + AUDIO ================= */
  function setPoster() {
    const v = VID(), posters = Object.keys((G.video || {}).posters || {}).map(Number);
    if (!posters.length) { v.removeAttribute("poster"); return; }
    const near = posters.reduce((a, b) => Math.abs(b - S.t) < Math.abs(a - S.t) ? b : a, posters[0]);
    const src = asset(G.video.posters[near]);
    if (v.getAttribute("poster") !== src) v.setAttribute("poster", src);
  }
  let loop = 0;
  function playLoop() {
    cancelAnimationFrame(loop);
    const step = () => { const v = VID(); if (!S.playing) return; if (!v.seeking && vsPend == null) { S.t = clipStart() + v.currentTime; tick(); if (CL.on) clipLoopStep(); } syncAudio(false); loop = requestAnimationFrame(step); };
    loop = requestAnimationFrame(step);
  }
  let stallT = 0, failToast = 0;
  function videoFailed() {
    const v = VID(); if (!G || S.view !== "review" || !v.getAttribute("src")) return;
    if (S.playing) { v.pause(); S.playing = false; transport(); }
    if (performance.now() - failToast > 4000) { failToast = performance.now(); toast("This game's video can't be read right now (the file is missing, still being written, or rift-review stopped). Close and reopen rift-review if it doesn't come back.", true); }
  }
  function videoInit() {
    const v = VID();
    v.addEventListener("ended", () => { S.playing = false; transport(); syncAudio(true); });
    v.addEventListener("pause", () => { if (S.playing && v.paused && !SCR) { S.playing = false; transport(); } syncAudio(true); });   // v.paused: a pause event from a scrub's own pause() arrives after play() was called again (use2 #1)
    v.addEventListener("error", () => videoFailed());
    v.addEventListener("waiting", () => { clearTimeout(stallT); if (S.playing) stallT = setTimeout(() => { if (S.playing && v.readyState < 3) { toast("The video isn't loading: rift-review may have stopped, or the file moved. Playback is waiting.", true); } }, 6000); });
    ["playing", "canplay", "seeked", "pause"].forEach(n => v.addEventListener(n, () => clearTimeout(stallT)));
    v.addEventListener("play", () => syncAudio(true));
    v.addEventListener("seeked", () => {
      syncAudio(true); seekBuffered();
      // scrubbing: the last seek finished, so the newest pointer position goes out on the next frame
      if (vsBusy) { vsBusy = 0; if (vsPend != null) requestAnimationFrame(flushSeek); }
    });
    v.addEventListener("progress", seekBuffered);
    v.addEventListener("loadedmetadata", () => {
      if (REAL && G && G.id === S.openId && v.duration && isFinite(v.duration) && Math.abs((G._videoDur || 0) - v.duration) > 0.5) {
        G._videoDur = v.duration; bindGame(G); if (S.view === "review") { transport(); timeline(); }
      }
      try { v.currentTime = Math.max(0, S.t - clipStart()); } catch (e) { /* not seekable yet */ }
      if (G && S.view === "review") seekbar();            // the bar spans the real video length now
    });
  }
  function setVideo() {
    const v = VID(), src = asset(G.video.src);
    if (v.getAttribute("src") !== src) {
      v.pause(); S.playing = false; v.preload = REAL ? "metadata" : "none"; v.classList.remove("vready"); v.setAttribute("src", src);
      const ready = () => v.classList.add("vready");
      v.addEventListener("loadeddata", ready, { once: true }); v.addEventListener("seeked", ready, { once: true });
      setTimeout(() => v.classList.add("vready"), 1200);       // never leave it hidden
    }
    v.playbackRate = S.speed;
    setPoster(); applyAudio();
  }
  let seekSkipped = false;   // the app's last seek could not be written to the video (not loaded / out of range): S.t is the truth then
  function togglePlay() {
    const v = VID();
    if (S.playing) { v.pause(); S.playing = false; savePos(); }
    else {
      // Take the video's own position unless the app has a seek still to apply (vsPend): a seek the app didn't make (media key,
      // OS media overlay, script) must not be undone by writing the stored S.t back (real-window test: seek to 300 s, Space -> 426 s).
      if (vsPend == null && !seekSkipped && v.readyState > 0 && isFinite(v.currentTime)) S.t = clipStart() + v.currentTime;
      seekSkipped = false;
      if (CL.on && S.t >= CL.b - 0.05 && S.t <= CL.b + 0.3) S.t = CL.a;   // clip mode: play at the out point = the clip again
      CL.prevT = S.t;
      const off = S.t - clipStart();
      if (off < 0 || (v.duration && off > v.duration)) S.t = clipStart();
      try { if (vsPend != null || Math.abs(v.currentTime - (S.t - clipStart())) > 0.05) v.currentTime = S.t - clipStart(); } catch (e) { /* not loaded */ }
      const p = v.play(); S.playing = true; playLoop();
      // AbortError = a pause or a new seek arrived before play() finished: not a failure (A2)
      if (p && p.catch) p.catch(e => { if (e && e.name === "AbortError") return; S.playing = false; transport(); if (REAL) toast("This video can't play here (no H.264 decoder in this browser?)", true); });
    }
    transport();
  }
  let lastMin = null;
  // Jumps start a little before the moment and play, like Regimen's player (Jason used it for months): death 8 s,
  // kill/assist/objective 5 s, note 3 s. Fix wave 1b, 2026-11-30.
  function leadOf(kind) {
    const k = String(kind || "");
    return /death|knocked/.test(k) ? CFG.leadDeath : /\bnt\b|note/.test(k) ? CFG.leadNote : CFG.leadKill;
  }
  // S.jumpT / S.jumpLead: where the last jump was aimed; a note added while the playhead is still in that lead-in is stamped there (A5). Any seek or scrub clears it.
  function jump(t, lead) { const L = lead == null ? CFG.leadNote : lead; S.backT = S.t; seek(t - L); S.jumpT = t; S.jumpLead = L; if (!S.playing) togglePlay(); }
  // key seeks (arrows, frame steps): the clock moves at once, video.currentTime follows with one seek in flight and always the
  // newest target, so holding a key updates the picture instead of aborting every seek (real WebView2 test 2, #1)
  function seekKey(t) {
    const [lo, hi] = span(); S.t = Math.max(lo, Math.min(hi, t)); S.jumpT = null;
    if (!S.playing) setPoster();
    tick(); vsPend = S.t;
    if (!vsBusy || performance.now() - vsBusy > 700) flushSeek();
  }
  function seek(t) {
    vsPend = null; S.jumpT = null;
    const v = VID(), vmax = v.duration && isFinite(v.duration) ? clipStart() + v.duration : DUR + OFF;
    S.t = Math.max(REAL ? 0 : OFF, Math.min(REAL ? vmax : DUR + OFF, t));
    seekSkipped = true;
    if (v.readyState > 0) { const off = S.t - clipStart(); if (off >= 0 && off <= v.duration) { v.currentTime = off; seekSkipped = false; } }
    if (!S.playing) setPoster();
    tick(); syncAudio(true);
  }
  // the last position per game (localStorage; reopening a game, or a reload, lands where he left off)
  const POS = "rr.pos";
  function savePos() {
    if (!REAL || !S.openId || S.view !== "review") return;
    try {
      const p = JSON.parse(localStorage.getItem(POS) || "{}"); delete p[S.openId]; p[S.openId] = Math.round(S.t * 10) / 10;
      const ks = Object.keys(p); ks.slice(0, Math.max(0, ks.length - 300)).forEach(k => delete p[k]);
      localStorage.setItem(POS, JSON.stringify(p));
    } catch (e) { /* storage off */ }
  }
  function loadPos(id) { try { const v = JSON.parse(localStorage.getItem(POS) || "{}")[id]; return typeof v === "number" ? v : null; } catch (e) { return null; } }
  addEventListener("pagehide", savePos);
  document.addEventListener("visibilitychange", () => { if (document.visibilityState === "hidden") savePos(); });
  let posKey = null;
  function tick() {
    const n = $("#tNow"), nt = timeTxt(); if (n && n.textContent !== nt) n.textContent = nt;
    seekPaint(); updateCursor(); markCurrentNote(); if (CL.on) clipHeadPaint();
    if (!SCR) { const k = Math.floor(S.t / 5); if (k !== posKey) { posKey = k; savePos(); } }   // position per game, every 5 s
    if (G.statless) return;
    const m = cursorMin();
    if (m !== lastMin) { lastMin = m; if (S.tab === "board" && S.view === "review") tabBody(); }
  }

  // audio picker: Mix = the video's own sound; any other set = video muted, one <audio> per picked track, kept in sync
  const AUD = {};
  function applyVolume() {
    const v = VID(); v.volume = S.vol; v.muted = S.muted || !S.audio.has("Mix");
    Object.values(AUD).forEach(a => { a.volume = S.vol; a.muted = S.muted; });
  }
  function applyAudio() {
    Object.keys(AUD).forEach(name => { if (!S.audio.has(name)) { const a = AUD[name]; a.pause(); a.removeAttribute("src"); try { a.load(); } catch (e) {} delete AUD[name]; } });
    if (REAL && G) {
      const v = VID();
      (G.audioTracks || []).forEach(tr => {
        if (tr.name === "Mix" || !S.audio.has(tr.name) || AUD[tr.name]) return;
        const a = new Audio(); a.preload = "auto"; a._state = "loading"; a._fix = 0;
        a.addEventListener("canplay", () => { a._state = "ok"; audioReadout(); });
        a.addEventListener("error", () => { a._state = "error"; audioReadout(); });
        a.addEventListener("loadedmetadata", () => syncAudio(true));
        a.src = `../media/${enc(G.id)}/track/${tr.id}.m4a`;
        a.playbackRate = S.speed;
        AUD[tr.name] = a;
        if (!v.paused) a.play().catch(() => {});
      });
    }
    applyVolume(); audioReadout();
  }
  function syncAudio(force) {
    const v = VID(), now = performance.now();
    Object.values(AUD).forEach(a => {
      if (a.readyState < 1) return;
      const drift = Math.abs(a.currentTime - v.currentTime);
      if (force || (drift > 0.08 && now - a._fix > 500)) { try { a.currentTime = v.currentTime; a._fix = now; } catch (e) { /* not seekable yet */ } }
      if (v.paused && !a.paused) a.pause();
      else if (!v.paused && a.paused && a.readyState >= 2) a.play().catch(() => {});
    });
  }
  function audioReadout() {
    const ro = $("#aread"); if (!ro) return;
    const picked = (G.audioTracks || []).filter(t => t.name !== "Mix" && S.audio.has(t.name)).map(t => t.name);
    const loading = picked.filter(n => AUD[n] && AUD[n]._state === "loading"), failed = picked.filter(n => AUD[n] && AUD[n]._state === "error");
    ro.className = "aread" + (failed.length ? " bad" : "");
    ro.title = "Mix is off: the video is muted and these tracks play in sync with it";
    ro.innerHTML = failed.length ? `${esc(failed.join(" + "))} track unavailable`
      : loading.length ? `<i class="eq wait"><b></b><b></b><b></b></i>Loading ${esc(loading.join(" + "))}…`
      : `<i class="eq"><b></b><b></b><b></b></i>Playing <b>${esc(picked.join(" + "))}</b>`;
  }

  /* ================= LIBRARY VIEW ================= */
  // Filters (declutter 2026-12-01, Jason: "the show champions in the library is cluttered"): one champion dropdown
  // (every champion, stat-less games too) + a Kept toggle; the whole row only from 6 games.
  const FILTER_FROM = 6;
  const plural = (n, one, many) => `${n} ${n === 1 ? one : (many || one + "s")}`;
  function filtered() {
    const base = lib.filter(inMode);
    if (lib.length < FILTER_FROM || curGame() === "fortnite") return base;
    return base.filter(g => (S.fChamp === "" || g.champion === S.fChamp) && (!S.fKept || g.kept));
  }
  function champCounts() {          // the champions of the queue tab; a picked champion with none in it stays listed (0)
    const n = {}; lib.filter(g => inMode(g) && !isFn(g)).forEach(g => { n[g.champion] = (n[g.champion] || 0) + 1; });
    if (S.fChamp && !n[S.fChamp]) n[S.fChamp] = 0;
    return Object.entries(n).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  }
  function filterRow() {
    const f = h("div", "lv-filter");
    const sel = h("select", "inp sel champsel"); sel.setAttribute("aria-label", "Champion");
    sel.appendChild(Object.assign(h("option", "", `All champions`), { value: "" }));
    champCounts().forEach(([c, n]) => { const o = h("option", "", `${esc(c)} (${n})`); o.value = c; sel.appendChild(o); });
    sel.value = S.fChamp; sel.onchange = () => { S.fChamp = sel.value; libview(); };
    const tog = (key, label, title) => { const b = h("button", "fchip" + (S[key] ? " on" : ""), label); b.type = "button"; b.title = title; b.setAttribute("aria-pressed", !!S[key]);
      b.onclick = () => { S[key] = !S[key]; libview(); }; return b; };
    f.append(sel, tog("fKept", `${ic("star", COL.mark, 12)}Kept`, "Only kept games"));
    if (S.fChamp || S.fKept) { const c = h("button", "lnk", "Clear"); c.type = "button"; c.onclick = () => { S.fChamp = ""; S.fKept = false; libview(); }; f.appendChild(c); }
    return f;
  }
  function libview() {
    const L = $("#libview"); L.innerHTML = "";
    $("#app").classList.remove("is-empty");
    if (S.libLoading) { L.innerHTML = `<div class="empty"><h1>Loading your games…</h1></div>`; $("#app").classList.add("is-empty"); return; }
    if (S.libError) {
      L.innerHTML = `<div class="empty"><h1>Couldn't read the library</h1><p>${esc(S.libError)}</p><button class="btn pri" id="libRetry">Try again</button></div>`;
      $("#app").classList.add("is-empty"); $("#libRetry").onclick = () => initReal(); return;
    }
    if (!lib.length) return emptyView(L);
    const mk = curMode(), MI = modeInfo(mk), kind = modeKind(mk);
    const rows = filtered(), st = rows.filter(statRow);
    if (!rows.find(g => g.id === S.selId)) S.selId = rows.length ? rows[0].id : S.selId;
    const w = wins(st);
    const avg = (arr, f) => arr.length ? arr.reduce((a, g) => a + f(g), 0) / arr.length : 0;
    const avgCs = avg(st, g => g.csPerMin), avgD = avg(st, g => g.kda[1]), avgKda = avg(st, g => (g.kda[0] + g.kda[2]) / Math.max(1, g.kda[1]));
    // the numbers of the tab: W–L except in Arena (placements), deaths judged against 5 only on the Rift, CS/min on the Rift and KDA elsewhere
    const stat = (v, l, c, t) => `<div class="lv-stat"${t ? ` title="${t}"` : ""}><div class="v ${c || ""}">${v}</div><div class="l">${l}</div></div>`;
    const nums = !st.length ? "" : [
      kind === "arena" ? stat(st.length, st.length === 1 ? "Game" : "Games") : stat(`${w}<span style="color:var(--tx3);font-weight:400">–</span>${st.length - w}`, "Wins – losses"),
      stat(avgD.toFixed(1), "Deaths / game", kind === "rift" ? (avgD <= 5 ? "good" : avgD >= 8 ? "bad" : "") : "", kind === "rift" ? "" : "Not judged against the Rift's 5-death line"),
      kind === "rift" ? stat(avgCs.toFixed(1), "CS / min") : stat(avgKda.toFixed(2), "KDA", "", "(kills + assists) / deaths, averaged per game"),
    ].join("");
    const gk = curGame(), anyFn = gk === "all" && rows.some(isFn);
    const why = gk === "fortnite" ? "Fortnite has no match stats to count: each game shows its elims and deaths"
      : kind === "none" ? (mk === "unknown" ? "these files have no match data and no queue: open the League client and select one to load it" : "Practice Tool and custom games have no result to count")
      : st.length === rows.length || !rows.length ? "" : mk === "all" ? `counted from ${st.length} of ${plural(rows.length, "game")}: ${anyFn ? "League " : ""}Ranked Solo/Duo, Ranked Flex and Normal only`
      : `counted from ${st.length} of ${plural(rows.length, "game")}: the rest have no match stats`;
    const counts0 = modeCounts(), modesUsed = MODES.filter(m => m.key !== "all" && counts0[m.key]).length;
    const nGame = lib.filter(inGame).length, gWord = gk === "fortnite" ? "Fortnite game" : gk === "league" ? "League game" : "game";
    const sub = mk === "all" || gk === "fortnite" ? `${plural(nGame, gWord)}${gk !== "all" ? ` of ${lib.length}` : ""} · newest first · double-click to review`
      : `<b>${esc(MI.tab)}</b> · ${plural(counts0[mk] || 0, "game")} of ${lib.length} · double-click to review`;
    const head = h("div", "lv-head", `
      <div><div class="sub">${sub}</div></div>
      ${nums || why ? `<div class="lv-stats" title="Counted from games with match stats only">${nums}${why ? `<div class="lv-stat-note">${why}</div>` : ""}</div>` : ""}`);
    head.firstElementChild.prepend(viewTabs("library"));
    L.appendChild(head);
    // the filter bar: queue tabs (once there are two queues) + champion / Kept (from 6 games)
    const showFn = fnCount() > 0, showModes = (!showFn || gk === "league") && (modesUsed >= 2 || mk !== "all"), showFilter = gk !== "fortnite" && lib.length >= FILTER_FROM;
    if (showFn || showModes || showFilter) {
      const fb = h("div", "lv-bar");
      if (showFn) fb.appendChild(gameBar());
      if (showModes) fb.appendChild(modeBar());
      if (showFilter) fb.appendChild(filterRow());
      L.appendChild(fb);
    }
    L.appendChild(h("div", "lv-cols", gk === "fortnite" ? `<span>Recording</span><span>Game</span><span>Result</span><span>Elims · deaths</span><span>Knocks</span><span>Length</span><span>Notes</span><span></span>`
      : `<span>Recording</span><span>${anyFn ? "Champion / game" : "Champion"}</span><span>Result</span><span>K / D / A</span><span>CS</span><span>Length</span><span>Notes</span><span></span>`));
    // the game being recorded right now (GET /api/recorder): League or Fortnite, with its running clock
    const rs = recState(), live = REC.st || {};
    if ((rs === "recording" || rs === "finishing") && (gk === "all" || gk === (live.game === "fortnite" ? "fortnite" : "league"))) {
      const gname = GAME_NAME[live.game] || "Game", fnLive = live.game === "fortnite", fin = rs === "finishing";
      L.appendChild(h("div", "lv-day", `<span>Now</span><span></span>`));
      L.appendChild(h("div", "lr live" + (fin ? " fin" : ""), `<div class="live-thumb">${fin ? "SAVING" : `<i class="recdot"></i>REC`}</div>
        <div class="who">${fnLive ? `<div class="ch">${fnIcon(48)}</div>` : ""}<div><div class="nm">${fin ? "Saving" : "Recording now"}</div><div class="vs">${gname} ${fnLive ? "match" : "game"} ${fin ? "just ended" : "in progress"}</div></div></div>
        <div><div class="res" style="color:${fin ? "var(--mark)" : "var(--bad)"}">${fin ? "Finishing" : "Live"}</div><div>${fin ? "the video is being saved" : fnLive ? "Fortnite" : "in game"}</div></div>
        <div class="na">${fin ? "" : fnLive ? "Elims after the match" : "Stats after the game"}</div><div></div>
        <div><div class="len" ${fin ? "" : "data-el"}>${fin ? "–" : clockTxt(recSince())}</div><div>${fin ? "" : "so far"}</div></div>
        <div><div style="font-size:12px;color:var(--tx2);margin-top:4px">${fin ? "Shows up below when it's done" : "Clip moments from it after the game"}</div></div><div></div>`));
    }
    if (!rows.length) L.appendChild(h("div", "na", `<p style="padding:20px 4px;font-size:14px">${!lib.some(inMode) ? `No ${esc(MI.tab)} games yet.` : "No games match these filters."}</p>`));
    let day = null;
    rows.forEach((g, i) => {
      const dk = dayKey(g.date);
      if (dk !== day) {
        day = dk; const same = kind === "arena" ? [] : rows.filter(x => dayKey(x.date) === dk && statRow(x)), w2 = wins(same);
        L.appendChild(h("div", "lv-day", `<span>${weekday(g.date)} ${dk}</span><span class="wl">${same.length < 2 ? "" : `${w2 ? `<span class="w" title="${plural(w2, "win")}">${w2}W</span>` : ""}${same.length - w2 ? `<span class="l" title="${plural(same.length - w2, "loss", "losses")}">${same.length - w2}L</span>` : ""}`}</span>`));
      }
      const r = h("div", "lr " + rowTint(g) + (g.id === S.selId ? " sel" : "")); r.dataset.id = g.id;
      g._drawnStats = g.hasStats;
      if (isFn(g)) {
        const f = g.fn;
        r.innerHTML = `<div class="thumb none fnthumb">${gg("fortnite", "#5E5870", 30)}</div>
          <div class="who"><div class="ch">${fnIcon(48)}</div><div><div class="nm">Fortnite</div><div class="vs"></div></div></div>
          <div><div class="res neu">${f.placement ? "Placed #" + f.placement : "Match"}</div><div>${timeOf(g.date)}</div></div>
          <div>${f.elims ? `<div class="kda">${f.kills}<span class="u">${f.kills === 1 ? "elim" : "elims"}</span>${f.placement ? `<span class="u fnpl">#${f.placement}</span>` : ""}</div><div>${esc(fnDeathTxt(f))}</div>`
            : `<div class="kda"><span class="d">${f.deaths.length}</span><span class="u">${f.deaths.length === 1 ? "death" : "deaths"}</span></div><div>${f.deaths.length === 1 ? "at " + m_ss(f.deaths[0]) : f.deaths.length ? f.deaths.map(m_ss).join(", ") : "no death recorded"}</div>`}</div>
          <div class="cs">${f.elims ? `<span class="v">${f.knocks}</span> <span class="l">${f.knocks === 1 ? "knock" : "knocks"}</span>` : ""}</div>
          <div><div class="len">${lenTxt(g.durationS)}</div><div>${g.durationS ? Math.round(g.durationS / 60) + " min" : ""}</div></div>
          <div>${counts(g)}<span class="kc-in">${keptTag(g)}</span></div>
          <div class="kc">${keptTag(g)}</div>`;
        r.onclick = () => selectRow(g.id); r.ondblclick = () => openGame(g.id); kbRow(r, () => openGame(g.id));
        L.appendChild(r);
        return;
      }
      const thumb = g.poster ? IMG(g.poster, 'class="thumb"') : `<div class="thumb none"></div>`;
      const opp = laneGame(g) && g.opponent;
      const who = `<div class="who"><div class="ch">${IMG(g.championIcon, 'class="c"')}${opp && g.opponentIcon ? IMG(g.opponentIcon, 'class="o"') : ""}</div><div><div class="nm">${esc(g.champion)}</div><div class="vs">${opp ? "vs " + esc(g.opponent) : ""}</div></div></div>`;
      const time = timeOf(g.date);
      if (g.kda) {
        const ratio = ((g.kda[0] + g.kda[2]) / Math.max(1, g.kda[1])).toFixed(2);
        r.innerHTML = `${thumb}${who}
          <div>${g.queue === "Practice" || g.queue === "Custom" ? `<div class="res neu">${g.queue === "Practice" ? "Practice Tool" : "Custom game"}</div><div>${time}</div>` : `<div class="res ${g.result === "Victory" ? "" : "bad"}" style="${g.result === "Victory" ? "color:#9fb4f0" : ""}">${g.result}</div><div><span class="q">${esc(g.queue)}</span> · ${time}</div>`}</div>
          <div><div class="kda">${kdaHTML(g.kda)}</div><div>${ratio} KDA</div></div>
          <div class="cs"><span class="v">${g.csPerMin.toFixed(1)}</span> <span class="l">CS/m</span></div>
          <div><div class="len">${lenTxt(g.durationS)}</div><div>${g.durationS ? Math.round(g.durationS / 60) + " min" : ""}</div></div>
          <div>${counts(g)}<span class="kc-in">${keptTag(g)}</span>${!REAL && i === 0 && !S.recording && !S.fChamp && !S.fKept ? '<div class="newline" style="font-size:12px;color:var(--tx2);margin-top:4px">New · ready ' + D.state.lastGameReadyS + ' s after the game</div>' : ""}</div>
          <div class="kc">${keptTag(g)}</div>`;
      } else {
        r.innerHTML = `${thumb}${who}
          <div><div class="res neu">No match stats</div><div>${g.queue ? `<span class="q">${esc(g.queue)}</span> · ` : ""}${time}</div></div>
          <div class="nost-msg"></div>
          <div><div class="len">${g.durationS ? lenTxt(g.durationS) : "–"}</div><div>${g.durationS ? Math.round(g.durationS / 60) + " min" : ""}</div></div>
          <div>${counts(g)}<span class="kc-in">${keptTag(g)}</span></div>
          <div class="kc">${keptTag(g)}</div>`;
      }
      r.onclick = () => selectRow(g.id);
      r.ondblclick = () => openGame(g.id);
      kbRow(r, () => openGame(g.id));
      L.appendChild(r);
    });
    libside();
  }
  // library keyboard: Up / Down select a row, Enter opens it (use2: the library had no keys)
  function libKey(ev) {
    const k = ev.key, tg = ev.target;
    if (!["ArrowUp", "ArrowDown", "Enter", "Home", "End"].includes(k) || S.libLoading || S.libError) return false;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(tg.tagName) || tg.isContentEditable || (k === "Enter" && tg.tagName === "BUTTON")) return false;
    const rows = filtered(); if (!rows.length) return false;
    ev.preventDefault();
    if (k === "Enter") { if (S.selId) openGame(S.selId); return true; }
    const i = rows.findIndex(g => g.id === S.selId);
    const j = k === "Home" ? 0 : k === "End" ? rows.length - 1 : Math.max(0, Math.min(rows.length - 1, (i < 0 ? 0 : i) + (k === "ArrowDown" ? 1 : -1)));
    if (rows[j].id === S.selId) return true;
    selectRow(rows[j].id);
    const el = $("#libview .lr.sel"); if (el) { el.scrollIntoView({ block: "nearest" }); if (viaKey) el.focus({ preventScroll: true }); }
    return true;
  }
  // selecting a row only moves the highlight and refreshes the side panel; rebuilding the whole list on every click reset
  // hover states, restarted transitions and re-created every picture (feel pass 2026-12-01)
  function selectRow(id) {
    if (S.selId === id) return;
    S.selId = id;
    document.querySelectorAll("#libview .lr.sel").forEach(x => x.classList.remove("sel"));
    const el = [...document.querySelectorAll("#libview .lr")].find(x => x.dataset.id === id); if (el) el.classList.add("sel");
    libside();
  }
  function emptyView(L) {
    L.innerHTML = `<div class="empty">
      <div class="empty-mark"><svg viewBox="0 0 20 20" width="56" height="56"><path d="M10 1.5 18.5 10 10 18.5 1.5 10Z" fill="none" stroke="#9584CC" stroke-width="1"/><path d="M6.5 13.5 13.5 6.5" stroke="#C2B6EC" stroke-width="1"/><circle cx="10" cy="10" r="1.6" fill="#C2B6EC"/></svg></div>
      <h1>No games yet</h1>
      <p>Play a League game or a Fortnite match. rift-recorder records it by itself: nothing to press, nothing to start.</p>
      <ol>
        <li><b>1</b><span>The recorder waits in the tray and starts when the game loads.</span></li>
        <li><b>2</b><span>About 40 s after the game ends it shows up here with your stats, ready to review.</span></li>
        <li><b>3</b><span>Open it, press <kbd>C</kbd> on a moment, trim it and save a clip you can paste straight into Discord.</span></li>
      </ol>
      <div class="empty-status"><i class="sdot ${["idle", "recording"].includes(S.recorder) ? "ok" : ""}"></i>${S.recorder === "unknown" ? "Recorder status unknown" : S.recorder === "idle" ? "Recorder on · waiting for your next game" : `Recorder ${esc(S.recorder)}`}</div>
    </div>`;
    $("#app").classList.add("is-empty");
    $(".empty").insertAdjacentHTML("beforeend", `<p class="na" style="font-size:13px;margin-top:18px">Each game then appears as a row with champion and opponent, result, K / D / A, CS per minute, length and your notes. Select one for the at-a-glance numbers and a Keep button; open it to review the video with the timeline and stats.</p>`);
  }
  function libside() {
    const s = $("#libside"); s.innerHTML = "";
    const g0 = (S.selId && lib.find(g => g.id === S.selId && inMode(g))) || filtered()[0] || selRow(); if (!g0) return;
    const sec1 = h("section", "ls-sec");
    if (isFn(g0)) {
      sec1.innerHTML = `<h4>Selected game <span>${dateShort(g0.date)}</span></h4>
        <div class="selg">${fnIcon(52)}
          <div><div style="font-size:19px;font-weight:600">Fortnite</div>
            <div class="eyebrow" style="margin-top:4px"><span class="res neu">${g0.fn.placement ? "Placed #" + g0.fn.placement : "Match"}</span>${g0.durationS ? `<span class="sep">·</span><span class="mono" style="letter-spacing:0;font-weight:500">${lenTxt(g0.durationS)}</span>` : ""}${g0.kept ? `<span class="sep">·</span>${keptTag(g0)}` : ""}</div></div>
          <div style="margin-left:auto;text-align:right"><div class="selkda">${g0.fn.elims ? `${g0.fn.kills}<span class="s"> </span><span style="font-size:14px;color:var(--tx2);font-weight:500">${g0.fn.kills === 1 ? "elim" : "elims"}${g0.fn.placement ? " · #" + g0.fn.placement : ""}</span>` : `<span class="d">${g0.fn.deaths.length}</span><span style="font-size:14px;color:var(--tx2);font-weight:500"> ${g0.fn.deaths.length === 1 ? "death" : "deaths"}</span>`}</div>
            <div style="font-size:12px;color:var(--tx2);margin-top:4px">${esc(g0.fn.elims ? fnDeathTxt(g0.fn) : "")}</div></div>
        </div>`;
      s.appendChild(sec1);
      const sec2 = h("section", "ls-sec ls-glance");
      sec2.innerHTML = `<div class="selbtns"><button class="btn pri" id="openReview">Review this game</button>
          <button class="btn ${g0.kept ? "on" : "ghost"}" id="keepBtn" title="Kept games are never deleted automatically">${ic("star", g0.kept ? COL.mark : "#A8A1B8", 14)}${g0.kept ? "Kept" : "Keep"}</button></div>
        <div class="na" style="margin-top:8px">${g0.kept ? "Kept games are never deleted automatically." : "Keep a game to protect it from automatic clean-up."}</div>
        <h4 style="margin-top:18px">At a glance</h4><div class="glbody" id="glBody"></div>`;
      s.appendChild(sec2);
      fillGlance(g0, $("#glBody", sec2));
      $("#openReview").onclick = () => openGame(g0.id);
      $("#keepBtn").onclick = ev => toggleKeep(g0, ev.currentTarget);
      return;
    }
    sec1.innerHTML = `<h4>Selected game <span>${dateShort(g0.date)}</span></h4>
      <div class="selg">
        ${IMG(g0.championIcon, 'width="52" height="52"')}
        <div><div style="font-size:19px;font-weight:600">${esc(g0.champion)} ${g0.opponent && laneGame(g0) ? `<span style="color:var(--tx2);font-weight:400;font-size:14px">vs ${esc(g0.opponent)}</span>` : ""}</div>
          <div class="eyebrow" style="margin-top:4px">${g0.kda && (g0.queue === "Practice" || g0.queue === "Custom") ? `<span class="res neu">${g0.queue === "Practice" ? "Practice Tool" : "Custom game"}</span>` : g0.kda ? `<span class="res ${g0.result === "Victory" ? "" : "bad"}" style="${g0.result === "Victory" ? "color:#9fb4f0" : ""}">${g0.result}</span>` : `<span class="res neu">No match stats</span>`}${g0.queue && !/^(Practice|Custom)$/.test(g0.queue) ? `<span class="sep">·</span><span>${esc(g0.queue)}</span>` : ""}${g0.durationS ? `<span class="sep">·</span><span class="mono" style="letter-spacing:0;font-weight:500">${lenTxt(g0.durationS)}</span>` : ""}${g0.kept ? `<span class="sep">·</span>${keptTag(g0)}` : ""}</div></div>
        ${g0.kda ? `<div style="margin-left:auto;text-align:right"><div class="selkda">${kdaHTML(g0.kda)}</div><div style="font-size:12px;color:var(--tx2);margin-top:4px">${g0.csPerMin.toFixed(2)} CS/min</div></div>` : ""}
      </div>`;
    s.appendChild(sec1);

    const sec2 = h("section", "ls-sec ls-glance");
    sec2.innerHTML = `<div class="selbtns"><button class="btn pri" id="openReview">Review this game</button>
        <button class="btn ${g0.kept ? "on" : "ghost"}" id="keepBtn" title="Kept games are never deleted automatically">${ic("star", g0.kept ? COL.mark : "#A8A1B8", 14)}${g0.kept ? "Kept" : "Keep"}</button></div>
      <div class="na" style="margin-top:8px">${g0.kept ? "Kept games are never deleted automatically." : "Keep a game to protect it from automatic clean-up."}</div>
      <h4 style="margin-top:18px">At a glance</h4><div class="glbody" id="glBody"></div>`;
    s.appendChild(sec2);
    fillGlance(g0, $("#glBody", sec2));

    const st = filtered().filter(statRow);       // A4: the panel follows the active filter (and the queue tab)
    const mk = curMode(), kind = modeKind(mk), MI = modeInfo(mk), judged = kind === "rift";
    const sec3 = h("section", "ls-sec");
    if (st.length >= 5) {                     // a trend needs a few games; one or two bars say nothing (look3)
      const games = st.slice(0, 20).reverse(), W = 440, H = 110, n = games.length, bw = W / Math.max(n, 6);
      const maxD = Math.max(...games.map(g => g.kda[1]), 10);
      // green / red judge deaths against the Rift's 5-death line; ARAM and the other modes get grey bars and no line
      const bars = games.map((g, i) => { const d = g.kda[1], bh = d / maxD * (H - 22); const c = !judged ? "var(--neu)" : d <= 5 ? "var(--good)" : d >= 8 ? "var(--bad)" : "var(--neu)";
        return `<rect x="${i * bw + 5}" y="${H - 16 - bh}" width="${bw - 10}" height="${bh}" fill="${c}" opacity=".85"/><text x="${i * bw + bw / 2}" y="${H - 20 - bh}" text-anchor="middle" font-size="12" font-family="Plex Mono" fill="#A8A1B8" style="paint-order:stroke;stroke:#07060B;stroke-width:3px;stroke-linejoin:round">${d}</text>
          ${kind === "arena" ? "" : `<rect x="${i * bw + 5}" y="${H - 10}" width="${bw - 10}" height="4" fill="${g.result === "Victory" ? "var(--ours)" : "var(--bad)"}" opacity=".7"/>`}`; }).join("");
      const y5 = H - 16 - 5 / maxD * (H - 22);
      sec3.innerHTML = `<h4>Deaths per game <span>${st.length > 20 ? "last 20 · " : ""}oldest → newest${kind === "arena" ? "" : " · bar under = result"}</span></h4>
        <div class="trend"><svg viewBox="0 0 ${W} ${H}" preserveAspectRatio="none">${bars}${judged ? `<line x1="0" x2="${W}" y1="${y5}" y2="${y5}" stroke="#4CC38A" stroke-dasharray="3 3" stroke-width="1"/>` : ""}</svg></div>
        ${judged ? `<div class="legend"><span><i style="background:var(--good)"></i>5 or fewer</span><span><i style="background:var(--neu)"></i>6–7</span><span><i style="background:var(--bad)"></i>8 or more</span><span style="color:var(--tx3)">dashed line = 5 deaths</span></div>`
          : `<div class="legend"><span style="color:var(--tx3)">Not judged: the 5-death line is for Summoner's Rift</span></div>`}`;
      s.appendChild(sec3);
    }
    const champs = {};
    st.forEach(g => { const c = champs[g.champion] || (champs[g.champion] = { icon: g.championIcon, n: 0, w: 0, d: 0, cs: 0 }); c.n++; c.w += g.result === "Victory" ? 1 : 0; c.d += g.kda[1]; c.cs += g.csPerMin; });
    if (Object.keys(champs).length >= 2) {
      const sec5 = h("section", "ls-sec");
      sec5.innerHTML = `<h4>By champion <span>${mk === "all" ? plural(st.length, "ranked or normal game") : plural(st.length, MI.tab + " game")}</span></h4><table class="sb">
        <tr><th>Champion</th><th>Games</th>${kind === "arena" ? "" : "<th>W–L</th>"}<th>Deaths</th><th>CS/m</th></tr>
        ${Object.entries(champs).sort((a, b) => b[1].n - a[1].n).map(([name, c]) => { const ad = c.d / c.n;
          return `<tr><td class="pl"><div>${IMG(c.icon)}<span>${esc(name)}</span></div></td><td>${c.n}</td>${kind === "arena" ? "" : `<td>${c.w}–${c.n - c.w}</td>`}<td class="${!judged ? "" : ad <= 5 ? "good" : ad >= 8 ? "bad" : ""}">${ad.toFixed(1)}</td><td>${(c.cs / c.n).toFixed(1)}</td></tr>`; }).join("")}</table>`;
      s.appendChild(sec5);
    }
    $("#openReview").onclick = () => openGame(g0.id);
    $("#keepBtn").onclick = ev => toggleKeep(g0, ev.currentTarget);
  }
  // the library's "at a glance" = the Glance tab's blocks for the game's queue (glanceSecs: ARAM has no lane opponent and
  // no Rift objectives, so no "Lead vs" table and no 0–0 Voidgrubs/Dragons/Baron/Herald rows)
  const GL_H = {};                          // last drawn height per glance kind: reserved while the next game's match loads
  const glanceKind = r => !r || !r.kda ? "none" : laneGame(r) ? "full" : modeOf(r) === "aram" ? "aram" : "deaths";
  function fillGlance(row, box) {
    if (isFn(row)) {           // everything is in the library row already (the sidecar's events): no match to load
      const ev = (row.sidecar && row.sidecar.events || []).filter(e => e && isFinite(e.t) && RiftModel.FN_KINDS[e.kind]).map(e => ({ t: +e.t, kind: e.kind, credited: e.credited, label: RiftModel.FN_KINDS[e.kind] + (e.weapon ? " · " + e.weapon : "") }));
      box.innerHTML = fnGlanceHTML(row.fn, ev);
      box.querySelectorAll("[data-t]").forEach(el => el.onclick = () => openGame(row.id, Math.max(0, +el.dataset.t - leadOf(el.dataset.k))));
      return;
    }
    const gk = glanceKind(row);
    const put = g => {
      if (S.selId !== row.id || S.view !== "library" || !box.isConnected) return;
      box.innerHTML = ""; box.style.minHeight = "";
      if (!g || g.statless) {
        box.appendChild(h("div", "na gl-none", g ? (bindGame(g), statlessLine()) :
          `Deaths <b class="${row.kda && row.kda[1] >= 8 ? "bad" : ""}" style="font-size:16px">${row.kda ? row.kda[1] : "–"}</b>. This demo row has no match data, so there is no lead or objective breakdown.`));
        return;
      }
      bindGame(g);
      glanceSecs(g).forEach(sec => box.appendChild(sec));
      box.querySelectorAll("[data-t]").forEach(el => el.onclick = () => openGame(row.id, +el.dataset.t));
      GL_H[glanceKind(row)] = box.offsetHeight;
    };
    if (!REAL) return put(row.id === D.game.matchId ? D.game : null);
    // the sections under the glance stay put while the match loads: reserve the height the last game of this kind took
    // (W8 measured them jumping ~472 px 25-112 ms after the first click on a game, CLS 0.038)
    box.style.minHeight = (GL_H[gk] || { full: 470, aram: 250, deaths: 130, none: 0 }[gk]) + "px";
    box.innerHTML = `<div class="na">Loading the match data…</div>`;
    getVM(row.id).then(g => { put(g); refreshRowBits(row); }).catch(e => { if (box.isConnected) { box.style.minHeight = ""; box.innerHTML = `<div class="na">Couldn't load this game: ${esc(e.message)}</div>`; } });
  }
  // a VM can fill in a row that had no match summary: redraw that row's cells once. Its queue may be known only now: it
  // stays in the tab it was clicked in (stick) until the tab changes, instead of vanishing under the pointer
  function refreshRowBits(row) {
    if (row._drawnStats === row.hasStats) return;
    row._drawnStats = row.hasStats;
    if (S.mode !== "all" && modeOf(row) !== S.mode) S.stick = row.id;
    if (row.hasStats && S.view === "library") libview();
  }
  async function toggleKeep(row, btn) {
    if (!row) return;
    if (!REAL) { row.kept = !row.kept; if (S.view === "library") libview(); else { rail(); gameHead(); } return; }
    btn = btn || $("#keepBtn"); if (btn) btn.disabled = true;
    try {
      const e = await API.call("POST", "keep/" + enc(row.id), { kept: !row.kept });
      if (e) Object.assign(row, { kept: !!e.kept, path: e.path, folder: e.folder });
      else row.kept = !row.kept;
    } catch (err) {
      toast(err.status === 409 ? "Can't move this game right now: it is still being written, or open in another program." : "Couldn't " + (row.kept ? "un-keep" : "keep") + " this game: " + netMsg(err), true);
    }
    if (S.view === "library") libview(); else { rail(); gameHead(); }
  }

  /* ================= SETTINGS (ui/SETTINGS.md) ================= */
  // One file for the recorder and this app. The panel edits a working copy of GET /api/settings and PUTs the whole object.
  const DEF_SETTINGS = {
    v: 1,
    recording: { home: "", leagueFolder: "", championCapGB: 200, unrankedKeep: 3, enabled: true, games: { league: true, fortnite: true }, fortniteCapGB: 100,
      recordQueues: { rankedSolo: true, rankedFlex: true, normal: true, aram: true, arena: true, other: true }, trimLoadingScreen: true },
    video: { cq: 22, maxMbps: 12, fps: 60, keyframeSeconds: 1, captureCursor: true,
      dynamic: { enabled: true, steps: ["preset", "framerate"], triggerSeconds: 3, recoverSeconds: 30, fastPreset: "p2", lowHeight: 1080, lowFps: 30 } },   // dynamic.forceLevel is test-only: not here, not in the panel
    audio: { spotifyExe: "Spotify.exe", discordExe: "Discord.exe", micInMix: true },
    integrations: { fpsLog: false, alertCommand: "" },   // streamConsolePing: no longer read (contract "Mark removal"); kept untouched if the file has it
    review: { leadDeath: 8, leadKill: 5, leadNote: 3, leadMark: 10, defaultAudio: "Mix", defaultSpeed: 1, timelineInFullscreen: false, openOn: "library" },
    updates: { auto: true },
  };
  const CFG = { ...DEF_SETTINGS.review };      // the review settings in force right now (leadOf, defaults at game open, startup)
  // Settings v2 (2026-12-01, Jason: "the settings are confusing"): saves by itself (no Save / Revert / unsaved dialog),
  // plain labels, one "applies from the next game" per section instead of on every row, no defaults column (a Reset
  // link appears only next to a changed value), video quality as presets with the raw numbers under Advanced.
  const QUEUES = [["rankedSolo", "Ranked Solo/Duo", "queue 420"], ["rankedFlex", "Ranked Flex", "queue 440"], ["normal", "Normal and Quickplay", "queues 400, 430, 480, 490"],
    ["aram", "ARAM", "queues 450, 2400"], ["arena", "Arena", "queues 1700, 1710"], ["other", "Everything else", "Practice Tool, custom games, events"]];
  // Dynamic quality (ui/SETTINGS.md video.dynamic): the steps it may take, cheapest first. RES_READY: the recorder does the
  // "smaller picture" step (wired 2026-12-10); false would show it as "coming in an update" again.
  const RES_READY = true;
  const DYN_STEPS = [["preset", "Faster encoding", "Same picture, less work for the graphics card"], ["resolution", "Smaller picture (off by default)", "Scales down to the height set under Advanced. Off by default: in tests the video could freeze for good after the size changed"], ["framerate", "Fewer frames per second", "Evenly, to the rate set under Advanced"]];
  const AUDIO_OPTS = ["Mix", "Game", "Game+Discord", "Game+Spotify", "Game+Spotify+Discord"];
  const CQ_PRESETS = [[26, "Smaller files"], [22, "Balanced"], [18, "Sharper"]];
  const LEADS = [["review.leadDeath", "Deaths"], ["review.leadKill", "Kills and objectives"], ["review.leadNote", "Notes"]];
  const NEXT = "Applies from your next game.", NOW = "Applies right away.";
  const SECTIONS = [
    { id: "recording", name: "Recording", advNote: "League install folder", about: "What gets recorded.", when: NEXT, rec: true, fields: [
      // one source of truth (2026-12-08): on / off, the two games and League's game modes live in the Recorder menu
      { key: "recording.recordQueues", type: "pointer", label: "What to record", why: "Recording on or off, League and Fortnite, and which League game modes: all in the Recorder menu, the button left of the gear in the title bar. Those apply within a second." },
      { key: "recording.trimLoadingScreen", type: "toggle", label: "Skip the loading screen", why: "The video starts when the game starts, not at the loading screen." },
      { key: "recording.leagueFolder", type: "path", empty: true, adv: true, ph: "Found by itself", label: "League install folder", why: "Only if League is installed somewhere unusual and the recorder can't see the client. Leave it empty: it checks C:\\Riot Games\\League of Legends, then where the Riot Client says League is." },
    ] },
    { id: "storage", name: "Storage", about: "Where recordings go, and when old ones are cleared out. Starred (kept) games are never deleted.", when: NEXT, rec: true, fields: [
      { key: "recording.home", type: "path", empty: true, ph: "Videos\\Rift Recorder in your user folder", label: "Recordings folder", why: "Each champion gets a folder in here, plus Unranked and Kept. Leave it empty for Videos\\Rift Recorder in your user folder; a folder that doesn't exist falls back to that." },
      { key: "recording.championCapGB", type: "num", label: "Space for ranked games", unit: "GB", min: 20, max: 4000, step: 10, why: "When ranked recordings take more than this, the oldest are deleted first." },
      { key: "recording.unrankedKeep", type: "num", label: "Unranked games to keep", unit: "games", min: 0, max: 50, step: 1, why: "Only the newest this many unranked games are kept." },
      { key: "recording.fortniteCapGB", type: "num", label: "Space for Fortnite games", unit: "GB", min: 10, max: 4000, step: 10, why: "Fortnite has its own folder and its own limit: above it, the oldest Fortnite recordings are deleted first. League's limits never count them." },
    ] },
    { id: "video", name: "Video", advNote: "exact quality, bitrate cap, keyframes", about: "How sharp recordings are, and how big the files get.", when: NEXT + " A game that's recording keeps its settings.", rec: true, fields: [
      { key: "video.cq", type: "quality", label: "Quality", why: "Balanced measured about 10 Mbps at 1440p 60 fps: roughly 2.3 GB for a 30-minute game." },
      { key: "video.fps", type: "seg", label: "Frame rate", opts: [[30, "30 fps"], [60, "60 fps"]], why: "60 is smoother when you step through a fight. 30 makes smaller files." },
      { key: "video.captureCursor", type: "toggle", label: "Show the mouse cursor", why: "Draws your cursor into the recording so you can see where you clicked. Turn off for a clean picture." },
      { key: "video.dynamic.enabled", type: "toggle", redraw: true, label: "Dynamic quality", why: "When something else is using your graphics card (Discord Go Live, a stream), the recorder lowers the quality a little instead of dropping frames, and goes back up when things are calm again. A game that was recorded while another program hogged the card used to come out at about 15 frames a second." },
      { key: "video.dynamic.steps", type: "steps", dep: "video.dynamic.enabled", label: "What it may lower", why: "Tried in this order, one step at a time, only while the recorder is falling behind." },
      { key: "video.cq", type: "num", adv: true, label: "Exact quality (CQ)", min: 15, max: 35, step: 1, why: "What the presets set: lower is sharper and bigger. Smaller files = 26, Balanced = 22, Sharper = 18." },
      { key: "video.maxMbps", type: "num", adv: true, label: "Bitrate cap", unit: "Mbps", min: 4, max: 60, step: 1, why: "Limits the busiest moments (team fights) so file sizes stay predictable." },
      { key: "video.keyframeSeconds", type: "num", adv: true, label: "Keyframe every", unit: "s", min: 1, max: 4, step: 1, why: "Shorter makes seeking and scrubbing faster, files slightly bigger. Keep it at 1." },
      { key: "video.dynamic.triggerSeconds", type: "num", adv: true, dep: "video.dynamic.enabled", label: "Lower the quality after", unit: "s behind", min: 1, max: 30, step: 1, why: "How many seconds in a row the recorder must be falling behind before it takes one step down." },
      { key: "video.dynamic.recoverSeconds", type: "num", adv: true, dep: "video.dynamic.enabled", label: "Raise it again after", unit: "s calm", min: 5, max: 600, step: 5, why: "How many calm seconds in a row before it goes one step back up. If the problem comes right back, it waits longer next time." },
      { key: "video.dynamic.fastPreset", type: "seg", adv: true, dep: "video.dynamic.enabled", label: "Faster encoding preset", opts: [["p1", "P1"], ["p2", "P2"], ["p3", "P3"], ["p4", "P4"]], why: "Normal recording uses P5. Lower numbers ask less of the graphics card's video encoder and cost a little sharpness. P2 is the default." },
      { key: "video.dynamic.lowHeight", type: "num", adv: true, dep: "video.dynamic.enabled", label: "Smaller picture height", unit: "px", min: 720, max: 1440, step: 10, why: "The height the picture shrinks to (the width follows). Skipped when the game is not taller than this." },
      { key: "video.dynamic.lowFps", type: "num", adv: true, dep: "video.dynamic.enabled", label: "Fewer frames per second", unit: "fps", min: 20, max: 60, step: 5, why: "The frame rate of the last step. 30 keeps motion even; skipped when it is not below the normal frame rate." },
    ] },
    { id: "audio", name: "Audio", about: "Each program is recorded on its own track, so in review you can play just the game, or the game with Discord.", when: NEXT, rec: true, fields: [
      { key: "audio.micInMix", type: "toggle", label: "Your microphone in the Mix track", why: "Mix is the track that plays by default." },
      { key: "audio.spotifyExe", type: "text", label: "Program for the Spotify track", why: "The program name as Task Manager shows it under Details, e.g. Spotify.exe." },
      { key: "audio.discordExe", type: "text", label: "Program for the Discord track", why: "Usually Discord.exe." },
    ] },
    { id: "review", name: "Playback", about: "How this window plays your games.", when: NOW, rec: false, fields: [
      { key: "review.leads", type: "leads", label: "Start jumps early", why: "Clicking a death, kill or note starts this many seconds before it, so you see what led up to it." },
      { key: "review.defaultAudio", type: "seg", label: "Audio when a game opens", opts: AUDIO_OPTS.map(a => [a, a.replace(/\+/g, " + ")]), why: "You can still switch tracks in the player." },
      { key: "review.defaultSpeed", type: "seg", label: "Speed when a game opens", opts: [0.25, 0.5, 1, 1.5, 2].map(x => [x, x + "×"]), why: "" },
      { key: "review.timelineInFullscreen", type: "toggle", label: "Big timeline open in full screen", why: "Otherwise it stays hidden until you press T or ▲ Timeline." },
      { key: "review.openOn", type: "seg", label: "When this window opens, show", opts: [["library", "Library"], ["lastGame", "Your last game"]], why: "" },
    ] },
    { id: "updates", name: "Updates", about: "rift-recorder updates itself from its GitHub releases. It checks when it starts and once a day, and installs only while nothing is recording and League and Fortnite are closed. Your settings and recordings are never touched.", when: NOW, rec: false, fields: [
      { key: "updates.auto", type: "toggle", label: "Update automatically", why: "Off: a new version is still downloaded, and a small green arrow in the title bar installs it when you click it." },
      { key: "updates.version", type: "updinfo", label: "Version", why: "" },
    ] },
    // No Connections section (Jason 2026-12-06: "the connections part you can just remove"): integrations.alertCommand,
    // fpsLog are for one person's setup (streamConsolePing retired 2026-12-09 with the marks). They stay settings.json keys that the recorder honours and
    // this panel keeps untouched when it saves (it PUTs the whole file it read); README "Settings" documents them.
  ];
  SECTIONS.forEach(s => s.fields.forEach(f => { f.sec = s; }));
  const ALLF = SECTIONS.flatMap(s => s.fields);
  // A20: the server names the setting by its file key, e.g. "must be between 20 and 4000 (recording.championCapGB)"; show the label instead
  const keyLabel = k => { const f = ALLF.find(x => x.key === k); if (f) return f.label.toLowerCase(); const l = LEADS.find(x => x[0] === k); return l ? "start " + l[1].toLowerCase() + " early" : ""; };
  const friendly = m => String(m == null ? "" : m).replace(/\s*\(((?:recording|video|audio|integrations|review)\.[A-Za-z.]+)\)/g, "")
    .replace(/\b((?:recording|video|audio|integrations|review)\.[A-Za-z.]*[A-Za-z])\b/g, x => keyLabel(x) || "that setting");
  const fKeys = f => f.type === "leads" ? LEADS.map(l => l[0]) : [f.key];
  const clone = o => JSON.parse(JSON.stringify(o));
  const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const getp = (o, k) => k.split(".").reduce((a, x) => a == null ? undefined : a[x], o);
  const setp = (o, k, v) => { const p = k.split("."); let a = o; p.slice(0, -1).forEach(x => { if (a[x] == null || typeof a[x] !== "object") a[x] = {}; a = a[x]; }); a[p[p.length - 1]] = v; };
  const fill = (d, src) => { Object.keys(src).forEach(k => { if (d[k] === undefined) d[k] = clone(src[k]); else if (src[k] && typeof src[k] === "object" && !Array.isArray(src[k]) && d[k] && typeof d[k] === "object") fill(d[k], src[k]); }); return d; };
  const SET = { saved: null, work: null, defaults: DEF_SETTINGS, path: "", reads: [], sec: "recording", err: {}, msg: "", loading: false, loadErr: null,
    saving: false, timer: 0, again: false, status: "", adv: false, prev: "library", cfgFirst: true };
  // demo mode keeps the file in memory; a few keys are marked as read by the "installed recorder" so both states show
  const DEMO_READS = ["recording", "video", "audio", "integrations"];   // the installed recorder reads all 15 (b80c6f3)
  const settingsDirty = () => !!(SET.work && SET.saved && !same(SET.work, SET.saved));
  const notDefault = f => fKeys(f).some(k => !same(getp(SET.work, k), getp(SET.defaults, k)));
  // the key counts as read when the recorder's published list has it (dotted, or as the bare name) or a parent of it
  const recReads = f => fKeys(f).every(k => SET.reads.some(r => r === k || r === k.split(".").pop() || k.startsWith(r + ".")));
  const errOf = f => { const k = Object.keys(SET.err).find(x => fKeys(f).some(fk => x === fk || x.startsWith(fk + "."))); return k ? SET.err[k] : ""; };
  const clearErr = keys => keys.forEach(fk => Object.keys(SET.err).forEach(k => { if (k === fk || k.startsWith(fk + ".")) delete SET.err[k]; }));

  function defaultAudioSet(g) {
    const want = String(CFG.defaultAudio || "Mix").split("+"), have = ((g && g.audioTracks) || []).map(t => t.name);
    return new Set(want.every(n => n === "Mix" || have.includes(n)) ? want : ["Mix"]);
  }
  // make the review settings take effect in the open app
  function applyReview(r, first) {
    const was = CFG.timelineInFullscreen;
    Object.assign(CFG, DEF_SETTINGS.review, r || {});
    ["leadDeath", "leadKill", "leadNote", "leadMark"].forEach(k => { CFG[k] = Math.max(0, +CFG[k] || 0); });
    if (first ? REAL : was !== CFG.timelineInFullscreen) {
      S.fsTl = !!CFG.timelineInFullscreen; if (REAL) pref("fsTl", S.fsTl);
      const p = PL(); if (p) p.classList.toggle("tl-open", S.fs && S.fsTl);
      if (G && S.view === "review") afterLayout();
    }
    if (!first && G && S.view !== "settings") VID().playbackRate = S.speed;
  }
  function adopt(r) {
    const s = clone((r && r.settings) || r || {});
    SET.defaults = (r && r.defaults) || SET.defaults;
    fill(s, SET.defaults);
    SET.saved = s; SET.work = clone(s);
    if (r && r.path) SET.path = r.path;
    if (r && Array.isArray(r.recorderReads)) SET.reads = r.recorderReads;
    applyReview(s.review, SET.cfgFirst); SET.cfgFirst = false;
  }
  async function settingsLoad(quiet) {
    SET.loadErr = null;
    if (!REAL) {
      if (!SET.saved) { SET.path = "%USERPROFILE%\\.rift-recorder\\settings.json"; SET.reads = DEMO_READS; adopt({ settings: clone(DEF_SETTINGS), defaults: DEF_SETTINGS }); }
      return;
    }
    if (SET.timer || SET.saving) return;            // never overwrite edits that are still on their way to the disk
    try { adopt(await API.get("settings")); }
    catch (e) { SET.loadErr = e.message; if (!quiet && !SET.saved) { SET.saved = null; SET.work = null; } }
  }
  async function settingsOpen() {
    SET.err = {}; SET.msg = ""; SET.status = ""; if (ST.section && !SET.opened) { SET.sec = ST.section; SET.adv = !!ST.adv; } SET.opened = true;
    SET.loading = true; settingsPaint();
    await settingsLoad(false);
    SET.loading = false; if (S.view === "settings") settingsPaint();
  }
  // the gear, Ctrl+, and Esc: open from anywhere, close back to where you were (back=true only closes)
  function toggleSettings(back) {
    if (back !== true && back !== undefined) back = false;     // a click event passed in by mistake is not "back" (the dead-gear bug)
    if (S.view === "settings") { settingsFlush(); viewNow(SET.prev || "library"); }
    else if (!back) { SET.prev = S.view; setView("settings"); }
  }
  addEventListener("beforeunload", () => { settingsFlush(); });

  // ---- autosave: every change is written ~0.5 s after the last edit (at once for clicks), and on leaving Settings
  function settingsSchedule(ms) {
    clearTimeout(SET.timer);
    SET.timer = setTimeout(() => { SET.timer = 0; settingsSave(); }, ms);
    SET.status = "pending"; settingsStatus();
  }
  function settingsFlush() { if (SET.timer) { clearTimeout(SET.timer); SET.timer = 0; settingsSave(); } }
  async function settingsSave() {
    if (!settingsDirty()) { SET.status = Object.keys(SET.err).length ? "invalid" : SET.status === "pending" ? "saved" : SET.status; settingsStatus(); return true; }
    if (Object.keys(SET.err).length) { SET.status = "invalid"; settingsStatus(); return false; }
    if (SET.saving) { SET.again = true; return false; }
    SET.saving = true; SET.msg = ""; SET.status = "saving"; settingsStatus();
    const sent = clone(SET.work), changed = diffKeys(SET.saved, sent);
    try {
      // read-modify-write (2026-12-08): the tray menu writes the same file, so only the keys edited here go onto what is on
      // disk now; a switch flipped in the tray a moment ago survives
      let body = sent;
      if (REAL) { try { const fresh = await API.get("settings"); body = fill(clone((fresh && fresh.settings) || {}), SET.defaults); changed.forEach(k => setp(body, k, clone(getp(sent, k)))); } catch (e) { body = sent; } }
      const r = REAL ? await API.call("PUT", "settings", body) : { settings: body, defaults: DEF_SETTINGS };
      const s = fill(clone((r && r.settings) || body), SET.defaults);
      SET.saved = s;
      // the working copy keeps what the person typed since it was sent; everything else follows the file
      const typed = diffKeys(sent, SET.work), w = clone(s); typed.forEach(k => setp(w, k, clone(getp(SET.work, k)))); SET.work = w;
      if (r && Array.isArray(r.recorderReads)) SET.reads = r.recorderReads;
      applyReview(s.review, false);
      SET.status = "saved";
    } catch (e) {
      if (e.field) { SET.err[e.field] = friendly(e.message); SET.status = "invalid"; markErrors(); }
      else { SET.status = "failed"; SET.msg = friendly(e.message); toast("Settings not saved: " + SET.msg, true); }
    }
    SET.saving = false; settingsStatus();
    if (SET.again) { SET.again = false; if (settingsDirty()) settingsSave(); }
    return SET.status === "saved";
  }
  function settingsStatus() {
    const el = $("#svStatus"); if (!el) return;
    const st = SET.status, nerr = Object.keys(SET.err).length;
    const txt = st === "saving" || st === "pending" ? "Saving…" : st === "invalid" || nerr ? "Not saved: fix the setting marked in red"
      : st === "failed" ? "Not saved: " + esc(SET.msg) + ` <button class="lnk" id="svRetrySave">Try again</button>` : st === "saved" ? `${ic("check", "#7fd1a0", 14)}Saved` : "Changes save by themselves";
    el.innerHTML = txt; el.className = "sv-status " + (st === "failed" || st === "invalid" || nerr ? "bad" : st === "saved" ? "ok" : "");
    const rb = $("#svRetrySave"); if (rb) rb.onclick = () => settingsSave();
  }
  function validate(f, v) {
    if (f.type === "num") return !isFinite(v) || v !== Math.round(v) ? "Enter a whole number" : v < f.min || v > f.max ? `Between ${f.min} and ${f.max}` : "";
    if (f.type === "path" || f.type === "text") return f.empty || String(v || "").trim() ? "" : "Can't be empty";
    return "";
  }
  function setVal(f, key, v, opts) {
    const o = opts || {};
    setp(SET.work, key, v); clearErr([key]);
    const bad = o.check ? validate(o.check, v) : "";
    if (bad) SET.err[key] = bad;
    if (o.redraw) settingsPaint(); else markErrors();
    settingsSchedule(o.slow ? 600 : 150);
  }
  function resetField(f) {
    fKeys(f).forEach(k => setp(SET.work, k, clone(getp(SET.defaults, k)))); clearErr(fKeys(f));
    settingsPaint(); settingsSchedule(150);
  }
  // cheap update while typing: error text and Reset links, no redraw (a redraw would drop the caret)
  function markErrors() {
    document.querySelectorAll("#svPane .sf").forEach(r => {
      const f = ALLF.find(x => x.key === r.dataset.key && String(!!x.adv) === r.dataset.adv); if (!f) return;
      const err = errOf(f); r.classList.toggle("bad", !!err);
      const e = $(".ferr", r); if (e) e.textContent = err;
      const rs = $(".sf-reset", r); if (rs) rs.hidden = !notDefault(f);
    });
    settingsStatus();
  }
  function stepper(f, key, val, onv) {
    const w = h("div", "step"), i = h("input", "inp num"); i.type = "text"; i.inputMode = "numeric"; i.value = val; i.setAttribute("aria-label", f.label);
    const clampTo = x => Math.max(f.min, Math.min(f.max, x));
    const dec = h("button", "stb", "−"), inc = h("button", "stb", "+"); dec.title = "Less"; inc.title = "More"; dec.type = inc.type = "button";
    dec.setAttribute("aria-label", "Less"); inc.setAttribute("aria-label", "More");
    const bump = d => { const cur = +i.value; const v = clampTo((isFinite(cur) ? Math.round(cur / f.step) * f.step : getp(SET.defaults, key)) + d); i.value = v; onv(v, false); };
    dec.onclick = () => bump(-f.step); inc.onclick = () => bump(f.step);
    i.oninput = () => onv(i.value.trim() === "" ? NaN : +i.value, true);
    i.onkeydown = ev => { if (ev.key === "ArrowUp") { ev.preventDefault(); bump(f.step); } else if (ev.key === "ArrowDown") { ev.preventDefault(); bump(-f.step); } else if (ev.key === "Enter") i.blur(); };
    w.append(dec, i, inc); return w;
  }
  function fieldRow(f) {
    const val = getp(SET.work, f.key), err = errOf(f);
    const row = h("div", "sf" + (err ? " bad" : "") + (f.adv ? " adv" : "")); row.dataset.key = f.key; row.dataset.adv = String(!!f.adv);
    const tag = f.sec.rec && SET.reads.length && !recReads(f) ? `<span class="stag" title="Saved, but the installed recorder doesn't read this setting yet. It takes effect once the recorder is updated.">Needs a recorder update</span>` : "";
    row.appendChild(h("div", "sf-l", `<div class="sf-lbl">${esc(f.label)}</div>${f.why ? `<div class="why">${esc(f.why)}</div>` : ""}${tag}`));
    const mid = h("div", "sf-c");
    if (f.type === "path" || f.type === "text") {
      const i = h("input", "inp" + (f.type === "path" ? " path" : " txt")); i.type = "text"; i.value = val == null ? "" : val; i.spellcheck = false; i.autocomplete = "off";
      if (f.ph) i.placeholder = f.ph;
      i.setAttribute("aria-label", f.label);
      i.oninput = () => setVal(f, f.key, i.value, { check: f, slow: true });
      i.onblur = () => { const t = i.value.trim(); if (t !== i.value) { i.value = t; setVal(f, f.key, t, { check: f }); } settingsFlush(); };
      i.onkeydown = ev => { if (ev.key === "Enter") i.blur(); };
      mid.appendChild(i);
    } else if (f.type === "num") {
      mid.appendChild(stepper(f, f.key, val, (v, typing) => setVal(f, f.key, v, { check: f, slow: typing })));
      if (f.unit) mid.appendChild(h("span", "unit", esc(f.unit)));
    } else if (f.type === "leads") {
      const g = h("div", "leads");
      LEADS.forEach(([k, name]) => {
        const lf = { label: "Start " + name.toLowerCase() + " early", min: 0, max: 30, step: 1, type: "num" };
        const c = h("div", "lead"); c.appendChild(h("div", "lead-l", esc(name)));
        const s = stepper(lf, k, getp(SET.work, k), (v, typing) => setVal(f, k, v, { check: lf, slow: typing }));
        c.appendChild(s); c.lastChild.appendChild(h("span", "unit", "s")); g.appendChild(c);
      });
      mid.appendChild(g);
    } else if (f.type === "toggle") {
      const b = h("button", "sw" + (val ? " on" : ""), `<i></i><span>${val ? "On" : "Off"}</span>`); b.type = "button"; b.setAttribute("role", "switch"); b.setAttribute("aria-checked", !!val); b.setAttribute("aria-label", f.label);
      b.onclick = () => { const nv = !getp(SET.work, f.key); b.classList.toggle("on", nv); b.setAttribute("aria-checked", nv); $("span", b).textContent = nv ? "On" : "Off"; setVal(f, f.key, nv, { redraw: !!f.redraw }); };
      mid.appendChild(b);
    } else if (f.type === "seg" || f.type === "quality") {
      const opts = f.type === "quality" ? CQ_PRESETS.concat(CQ_PRESETS.some(o => o[0] === val) ? [] : [[val, "Custom (CQ " + val + ")"]]) : f.opts;
      const g = h("div", "seg"); g.setAttribute("role", "radiogroup"); g.setAttribute("aria-label", f.label);
      opts.forEach(([v, name]) => { const b = h("button", "segb" + (v === val ? " on" : ""), esc(name)); b.type = "button"; b.setAttribute("role", "radio"); b.setAttribute("aria-checked", v === val);
        b.onclick = () => { g.querySelectorAll(".segb").forEach(x => { x.classList.toggle("on", x === b); x.setAttribute("aria-checked", x === b); }); setVal(f, f.key, v, { redraw: f.type === "quality" && !CQ_PRESETS.some(o => o[0] === getp(SET.work, f.key)) }); }; g.appendChild(b); });
      mid.appendChild(g);
    } else if (f.type === "updinfo") {
      mid.innerHTML = updInfoHTML(); const nb = $("#updNotes", mid); if (nb) nb.onclick = whatsNew;
    } else if (f.type === "pointer") {
      const b = h("button", "btn ghost", `<i class="rdot-mini st-${recState()}"></i>Open the Recorder menu`); b.type = "button";
      b.onclick = ev => { ev.stopPropagation(); recOpen(viaKey); }; mid.appendChild(b);
    } else if (f.type === "steps") {
      const g = h("div", "qlist");
      const dv = SET.work && getp(SET.work, "video.dynamic") || {};
      DYN_STEPS.forEach(([k, name, sub]) => { const on = Array.isArray(val) && val.includes(k);
        const sub2 = k === "resolution" ? `${dv.lowHeight || 1080}p, the picture shrinks` : k === "framerate" ? `${dv.lowFps || 30} fps instead of ${getp(SET.work, "video.fps") || 60}` : "P5 to " + String(dv.fastPreset || "p2").toUpperCase();
        const b = h("button", "qb" + (on ? " on" : ""), `<i class="box">${on ? ic("check", "#fff", 11) : ""}</i><span><b>${esc(name)}</b><small>${esc(sub2)}</small></span>`);
        b.type = "button"; b.setAttribute("role", "checkbox"); b.setAttribute("aria-checked", on); b.title = sub;
        b.onclick = () => { const cur = Array.isArray(getp(SET.work, f.key)) ? getp(SET.work, f.key) : []; const nxt = DYN_STEPS.map(x => x[0]).filter(x => x === k ? !cur.includes(k) : cur.includes(x));
          const o = nxt.includes(k); b.classList.toggle("on", o); b.setAttribute("aria-checked", o); $(".box", b).innerHTML = o ? ic("check", "#fff", 11) : ""; setVal(f, f.key, nxt, {}); }; g.appendChild(b); });
      mid.appendChild(g);
    } else if (f.type === "queues") {
      const g = h("div", "qlist");
      QUEUES.forEach(([k, name, ids]) => { const on = !!(val && val[k]);
        const b = h("button", "qb" + (on ? " on" : ""), `<i class="box">${on ? ic("check", "#fff", 11) : ""}</i><span><b>${esc(name)}</b>${k === "other" ? `<small>${esc(ids)}</small>` : ""}</span>`);
        b.type = "button"; b.setAttribute("role", "checkbox"); b.setAttribute("aria-checked", on); b.title = ids;
        b.onclick = () => { const o = { ...(getp(SET.work, f.key) || {}) }; o[k] = !o[k]; b.classList.toggle("on", o[k]); b.setAttribute("aria-checked", o[k]); $(".box", b).innerHTML = o[k] ? ic("check", "#fff", 11) : ""; setVal(f, f.key, o, {}); }; g.appendChild(b); });
      mid.appendChild(g);
    }
    const foot = h("div", "sf-foot");
    foot.appendChild(h("div", "ferr", esc(err)));
    const rs = h("button", "lnk sf-reset", "Reset to default"); rs.type = "button"; rs.hidden = !notDefault(f) || f.adv && f.key === "video.cq" || f.type === "pointer" || f.type === "updinfo";
    rs.title = "Default: " + fKeys(f).map(k => String(getp(SET.defaults, k))).join(" / "); rs.onclick = () => resetField(f);
    foot.appendChild(rs); mid.appendChild(foot);
    row.appendChild(mid);
    return row;
  }
  function settingsPaint() {
    const el = $("#setview");
    if (!$("#svPane", el)) {
      el.innerHTML = `<div class="sv-head"><h1>Settings</h1><span class="sv-status" id="svStatus" role="status" aria-live="polite"></span><button class="btn pri" id="svDone" title="Back (Esc)">Done</button></div>
        <div class="sv-body"><nav class="sv-nav" id="svNav" aria-label="Settings sections"></nav><div class="sv-pane" id="svPane"></div></div>`;
      $("#svDone").onclick = () => toggleSettings(true);
    }
    const nav = $("#svNav"), pane = $("#svPane"), keep = pane.scrollTop, entering = SET.painted !== SET.sec;
    nav.innerHTML = ""; pane.innerHTML = ""; calm(nav); calm(pane);
    pane.classList.toggle("enter", entering); SET.painted = SET.sec;
    SECTIONS.forEach(sec => {
      const b = h("button", "sv-tab" + (sec.id === SET.sec ? " on" : ""), esc(sec.name));
      if (SET.work && sec.fields.some(f => errOf(f))) b.appendChild(h("i", "errdot", ""));
      b.onclick = () => { SET.sec = sec.id; settingsPaint(); pane.scrollTop = 0; }; nav.appendChild(b);
    });
    nav.appendChild(h("div", "sv-keys", `<div title="${esc(SET.path || "%USERPROFILE%\\.rift-recorder\\settings.json")}">Saved in <span class="mono">settings.json</span></div><div><kbd>Ctrl</kbd> <kbd>,</kbd> or <kbd>Esc</kbd> closes</div>`));
    if (SET.loading && !SET.work) { SET.painted = null; pane.innerHTML = `<div class="sv-note">Loading the settings…</div>`; settingsStatus(); return; }
    if (!SET.work) { pane.innerHTML = `<div class="sv-note bad">Couldn't read the settings: ${esc(SET.loadErr || "unknown error")}<div style="margin-top:12px"><button class="btn pri" id="svRetry">Try again</button></div></div>`; $("#svRetry").onclick = settingsOpen; settingsStatus(); return; }
    const sec = SECTIONS.find(s => s.id === SET.sec) || SECTIONS[0];
    pane.appendChild(h("div", "sp-head", `<h2>${esc(sec.name)}</h2><div class="sub">${esc(sec.about)}</div><div class="when ${sec.rec ? "" : "now"}">${esc(sec.when)}</div>`));
    if (SET.loadErr) pane.appendChild(h("div", "sv-banner bad", "Couldn't refresh from disk: " + esc(SET.loadErr)));
    if (sec.rec && !SET.reads.length && REAL) pane.appendChild(h("div", "sv-banner", "The recorder hasn't said which settings it reads yet (it does when it starts). Changes are saved either way."));
    const list = h("div", "sf-list");
    const shown = f => !f.dep || getp(SET.work, f.dep) !== false;   // a setting that belongs to a switch hides while the switch is off
    sec.fields.filter(f => !f.adv && shown(f)).forEach(f => list.appendChild(fieldRow(f)));
    const adv = sec.fields.filter(f => f.adv && shown(f));
    if (adv.length) {
      const t = h("button", "lnk sv-adv", (SET.adv ? "▾ Hide advanced" : "▸ Advanced") + ` <span>${esc(sec.advNote || "")}</span>`); t.type = "button";
      t.setAttribute("aria-expanded", SET.adv); t.onclick = () => { SET.adv = !SET.adv; SET.advJust = SET.adv; settingsPaint(); };
      list.appendChild(t);
      if (SET.adv) adv.forEach(f => { const r = fieldRow(f); if (SET.advJust) r.classList.add("enter"); list.appendChild(r); });
      SET.advJust = false;
    }
    pane.appendChild(list);
    pane.scrollTop = keep;
    settingsStatus();
  }

  /* ================= RECORDER MENU (2026-12-08) ================= */
  // Jason: "we need to be able to enable and disable the recorder, because right now it's just always on ... for both games
  // separately ... not in the settings ... just like a whole menu for that". A menu that drops from the Recorder button
  // next to the gear: it says what the recorder is doing right now (GET /api/recorder, contract CONTRACT-fortnite-onoff.md)
  // and holds the master switch, League (with its game modes, moved here from Settings) and Fortnite. A popover rather than
  // a view: it opens over the library, a review or Settings without losing your place, and the title-bar button that opens
  // it is also the status light. Each change is written at once: read the file, change that one key, write it back
  // (the tray menu writes the same file), so neither clobbers the other.
  const REC = { st: null, err: "", open: false, poll: 0, clock: 0, key: "", writing: 0, lastWrite: 0, mismatch: 0, saveSt: "", saveMsg: "", back: null, demo: null };
  const GAME_NAME = { league: "League", fortnite: "Fortnite" };
  function recState() {
    const s = REC.st;
    if (!s) return "unknown";
    if (s.running === false) return "down";
    return ["off", "idle", "recording", "finishing"].includes(s.state) ? s.state : "unknown";
  }
  const recSince = () => REC.st && REC.st.since ? Math.max(0, (Date.now() - REC.st.since) / 1000) : null;
  const clockTxt = s => s == null ? "" : s >= 3600 ? Math.floor(s / 3600) + ":" + mmss(s % 3600) : mmss(s);
  const savedOr = (k, d) => { const v = SET.saved ? getp(SET.saved, k) : undefined; return v === undefined ? d : v; };
  // the games that would record now, from the file (what the switches show), else from the recorder's own status
  function gamesOn() {
    const s = REC.st || {}, en = savedOr("recording.enabled", s.enabled !== false), g = (s.games || {});
    return en ? ["league", "fortnite"].filter(k => savedOr("recording.games." + k, g[k] !== false)) : [];
  }
  function recButton() {
    const b = $("#tbRec"); if (!b) return;
    const st = recState(), s = REC.st || {}, game = GAME_NAME[s.game] || "";
    const on = gamesOn();
    const lab = st === "recording" ? `Recording${game ? " " + game : ""}` : st === "finishing" ? "Saving the game" : st === "off" ? "Recording off"
      : st === "idle" ? (on.length ? "Waiting for a game" : "Both games off") : st === "down" ? "Recorder not running" : "Recorder";
    const cl = "tb-rec st-" + (st === "idle" && !on.length ? "off" : st) + (REC.open ? " open" : "");
    if (b.className !== cl) b.className = cl;
    const html = `<i class="rdot"></i><span class="rlab">${lab}</span>${st === "recording" ? `<span class="mono rel" data-el>${clockTxt(recSince())}</span>` : ""}<svg class="car" viewBox="0 0 10 10" width="10" height="10" aria-hidden="true"><path d="M2 3.6 5 6.6l3-3" fill="none" stroke="currentColor" stroke-width="1.4"/></svg>`;
    if (b._h !== html) { b._h = html; b.innerHTML = html; }
    b.setAttribute("aria-expanded", REC.open);
    b.title = (st === "recording" ? `Recording ${game || "a game"}. ` : "") + "Recorder: turn recording on or off, per game";
  }
  // the elapsed clocks (title bar, menu, the library's live row) tick once a second, only while recording and visible
  function recClock() {
    const want = recState() === "recording" && document.visibilityState === "visible";
    if (want && !REC.clock) REC.clock = setInterval(() => { const t = clockTxt(recSince()); document.querySelectorAll("[data-el]").forEach(e => { if (e.textContent !== t) e.textContent = t; }); }, 1000);
    else if (!want && REC.clock) { clearInterval(REC.clock); REC.clock = 0; }
  }
  function applyRec(st) {
    REC.st = st;
    const rs = recState();
    S.recorder = { recording: "recording", idle: "idle", off: "off", finishing: "finishing", down: "not running" }[rs] || "unknown";
    titlebar(); recClock();
    if (REC.open) { recNowPaint(); recSync(); }
    const key = rs + ":" + ((st && st.game) || "");
    if (key !== REC.key) { const was = REC.key; REC.key = key; if (was && S.view === "library" && !S.libLoading && !S.libError) libview(); }
    // the tray (or a hand edit) changed the file: the recorder's view differs from ours for two polls in a row -> re-read it
    if (REAL && REC.open && st && st.running !== false && SET.saved && !REC.writing && Date.now() - REC.lastWrite > 2500 && !SET.timer && !SET.saving) {
      const g = st.games || {}, differs = st.enabled !== savedOr("recording.enabled", true) || ["league", "fortnite"].some(k => g[k] !== undefined && g[k] !== savedOr("recording.games." + k, true));
      REC.mismatch = differs ? REC.mismatch + 1 : 0;
      if (REC.mismatch >= 2) { REC.mismatch = 0; settingsLoad(true).then(() => { if (REC.open) { recSync(); recNowPaint(); } titlebar(); }); }
    }
  }
  // demo mode: the recorder follows the in-memory settings like the real one (contract: off when disabled, a game switched
  // off mid-recording is stopped and saved = finishing)
  function demoRec() {
    const d = REC.demo || (REC.demo = { base: ST.rec || (ST.recording ? "recording-league" : "idle"), since: Date.now() - 872e3 });
    if (d.base === "notrunning") return { running: false };
    const en = savedOr("recording.enabled", true), g = { league: savedOr("recording.games.league", true), fortnite: savedOr("recording.games.fortnite", true) };
    let state = d.base, game = null, since = d.since;
    if (d.base.startsWith("recording-")) { state = "recording"; game = d.base.slice(10); if (!en || !g[game]) { state = "finishing"; since = Date.now() - 2e3; } }
    else if (d.base === "finishing") { game = "league"; since = Date.now() - 6e3; }
    if (!en && state !== "finishing") state = "off";
    return { v: 1, pid: 4242, updated: Date.now(), state, game, since, enabled: en, games: g, fortniteFound: ST.fnf !== false, running: true };
  }
  async function recFetch() {
    if (!REAL) { applyRec(demoRec()); return; }
    try { const r = await API.get("recorder"); REC.err = ""; applyRec(r); }
    catch (e) { REC.err = e.status === 404 ? "old" : e.message || "error"; applyRec(null); }
  }
  // cheap refresh of the title-bar light: at open, when the window comes back into view, and every 15 s while it is visible
  let recTimer = 0;
  function recWatch() {
    recFetch();
    if (!REAL || recTimer) return;
    recTimer = setInterval(() => { if (document.visibilityState === "visible" && !REC.open) recFetch(); }, 15000);
    document.addEventListener("visibilitychange", () => { recClock(); if (document.visibilityState === "visible") recFetch(); });
  }

  // ---- the menu
  const SWH = (id, label) => `<button type="button" class="sw" role="switch" id="${id}" aria-label="${esc(label)}" aria-checked="false"><i></i><span>Off</span></button>`;
  function recBuild() {
    const m = h("div", "recmenu"); m.id = "recMenu"; m.setAttribute("role", "dialog"); m.setAttribute("aria-label", "Recorder");
    m.innerHTML = `
      <div class="rm-now" id="rmNow" role="status" aria-live="polite"></div>
      <div class="rm-sec rm-master">
        <div class="rm-row"><div class="rm-txt"><div class="rm-lbl">Recording</div><div class="rm-why">The master switch. Off records nothing, whatever the games below say.</div></div>${SWH("rmAll", "Recording")}</div>
      </div>
      <div class="rm-sec rm-games" id="rmGames">
        <div class="rm-cap"><span class="lbl-caps">Games</span><span class="rm-offnote" id="rmOffNote">Recording is off: these are kept for when you turn it on</span></div>
        <div class="rm-game" id="rmLeague">
          <div class="rm-row"><span class="rm-gi">${gg("league", "#C2B6EC", 18)}</span><div class="rm-txt"><div class="rm-lbl">League of Legends</div><div class="rm-why">Records the game modes ticked here. Replays and spectated games never.</div></div>${SWH("rmLg", "Record League")}</div>
          <div class="qlist rm-q" id="rmQ" role="group" aria-label="League game modes to record"></div>
        </div>
        <div class="rm-game" id="rmFortnite">
          <div class="rm-row"><span class="rm-gi">${gg("fortnite", "#C2B6EC", 18)}</span><div class="rm-txt"><div class="rm-lbl">Fortnite</div><div class="rm-why">Records each match from the drop to the end, with your kills and deaths marked.</div></div>${SWH("rmFn", "Record Fortnite")}</div>
          <div class="rm-warn" id="rmFnWarn" hidden>Fortnite wasn't found on this PC (there is no Fortnite log folder yet). The switch still works: matches are recorded once Fortnite is installed and played here.</div>
        </div>
      </div>
      <div class="rm-foot"><span>Changes apply within a second. Switching a game off while it is recording stops and saves that recording.</span><span class="rm-saved" id="rmSaved" role="status" aria-live="polite"></span></div>`;
    const q = $("#rmQ", m);
    QUEUES.forEach(([k, name, ids]) => {
      const b = h("button", "qb", `<i class="box"></i><span><b>${esc(name)}</b>${k === "other" ? `<small>Practice, customs, events</small>` : ""}</span>`);
      b.type = "button"; b.dataset.q = k; b.setAttribute("role", "checkbox"); b.title = ids;
      b.onclick = () => recWrite("recording.recordQueues." + k, !savedOr("recording.recordQueues." + k, true));
      q.appendChild(b);
    });
    $("#rmAll", m).onclick = () => recWrite("recording.enabled", !savedOr("recording.enabled", true));
    $("#rmLg", m).onclick = () => recWrite("recording.games.league", !savedOr("recording.games.league", true));
    $("#rmFn", m).onclick = () => recWrite("recording.games.fortnite", !savedOr("recording.games.fortnite", true));
    return m;
  }
  function recPlace() {
    const m = $("#recMenu"), b = $("#tbRec"); if (!m || !b) return;
    const r = b.getBoundingClientRect();
    m.style.right = Math.max(8, Math.round(innerWidth - r.right)) + "px"; m.style.top = Math.round(r.bottom + 6) + "px";
    m.style.maxHeight = (innerHeight - r.bottom - 16) + "px";
  }
  // the status block: what the recorder is doing right now, in one line plus one line of what that means
  function recNowPaint() {
    const el = $("#rmNow"); if (!el) return;
    const st = recState(), s = REC.st || {}, game = GAME_NAME[s.game] || "", on = gamesOn().map(k => GAME_NAME[k]);
    let title, sub, cls = st;
    if (st === "recording") { title = `Recording ${game || "a game"} <span class="mono rel" data-el>${clockTxt(recSince())}</span>`; sub = `It stops by itself when the ${s.game === "fortnite" ? "match" : "game"} ends; clip your moments from it afterwards.`; }
    else if (st === "finishing") { title = `Saving the last ${game ? game + " " : ""}${s.game === "fortnite" ? "match" : "game"}`; sub = `Finishing the video${s.game === "league" ? " and loading the match stats" : s.game === "fortnite" ? " and reading the replay for your kills" : ""}. It shows up in the library when it's done.`; }
    else if (st === "idle" && on.length) { title = "Waiting for a game"; sub = `Starts by itself when a ${on.join(" or ")} ${on.length > 1 || on[0] === "Fortnite" ? "match" : "game"} loads.`; }
    else if (st === "idle") { cls = "off"; title = "Both games are off"; sub = "Recording is on, but League and Fortnite are both switched off below, so nothing is recorded."; }
    else if (st === "off") { title = "Recording is off"; sub = "Nothing is recorded until you switch Recording back on."; }
    else if (st === "down") { title = "Recorder not running"; sub = "The rift-recorder tray app isn't running, so nothing is recorded right now. The switches still save; they apply when it starts."; }
    else { cls = "unknown"; title = "Recorder status unknown"; sub = REC.err === "old" ? "This review window is older than the recorder menu, so it can't read what the recorder is doing. The switches still save." : "Couldn't read what the recorder is doing. The switches still save."; }
    const html = `<div class="rm-state st-${cls}"><i class="rdot"></i><span class="rm-title">${title}</span></div><div class="rm-sub">${sub}</div>`;
    // the clock span is rewritten by recClock; rebuild only when anything else changed
    const key = html.replace(/<span class="mono rel" data-el>[^<]*<\/span>/, "");
    if (el._k !== key) { el._k = key; el.innerHTML = html; }
  }
  // switches and boxes change in place (the knob glides, focus stays), never rebuilt
  function recSync() {
    const m = $("#recMenu"); if (!m) return;
    const ok = !!SET.saved, en = !!savedOr("recording.enabled", true), lg = !!savedOr("recording.games.league", true), fn = !!savedOr("recording.games.fortnite", true);
    const sw = (id, on, dis) => { const b = $("#" + id, m); b.classList.toggle("on", on); b.setAttribute("aria-checked", on); $("span", b).textContent = on ? "On" : "Off"; b.disabled = dis; };
    sw("rmAll", en, !ok); sw("rmLg", lg, !ok || !en); sw("rmFn", fn, !ok || !en);
    $("#rmGames", m).classList.toggle("dis", !en);
    $("#rmLeague", m).classList.toggle("dis", en && !lg); $("#rmFortnite", m).classList.toggle("dis", en && !fn);
    $("#rmOffNote", m).hidden = en;
    m.querySelectorAll(".qb").forEach(b => { const on = !!savedOr("recording.recordQueues." + b.dataset.q, true);
      b.classList.toggle("on", on); b.setAttribute("aria-checked", on); b.disabled = !ok || !en || !lg;
      const box = $(".box", b), want = on ? ic("check", "#fff", 11) : ""; if (box.innerHTML !== want) box.innerHTML = want; });
    $("#rmFnWarn", m).hidden = !(REC.st && REC.st.running !== false && REC.st.fortniteFound === false);
    recSaved();
  }
  function recSaved() {
    const el = $("#rmSaved"); if (!el) return;
    const st = !SET.saved ? (SET.loadErr ? "loaderr" : "loading") : REC.writing ? "saving" : REC.saveSt;
    const html = st === "loading" ? "Reading the settings…" : st === "loaderr" ? `Couldn't read the settings <button class="lnk" id="rmRetry" type="button">Try again</button>`
      : st === "saving" ? "Saving…" : st === "saved" ? `${ic("check", "#7fd1a0", 14)}Saved` : st === "failed" ? "Not saved: " + esc(REC.saveMsg) : "";
    if (el._h !== html) { el._h = html; el.innerHTML = html; el.className = "rm-saved " + (st === "saved" ? "ok" : st === "failed" || st === "loaderr" ? "bad" : ""); }
    const r = $("#rmRetry"); if (r) r.onclick = () => recLoadSettings();
  }
  async function recLoadSettings() {
    if (SET.timer || SET.saving) { recSync(); return; }      // Settings has edits on their way to the disk: keep them
    if (!SET.saved) recSaved();
    await settingsLoad(true);
    recSync(); recNowPaint(); titlebar();
  }
  // leaf keys whose values differ between two settings objects ("recording.games.league", ...)
  function diffKeys(a, b, pre, out) {
    out = out || []; pre = pre || "";
    const ks = new Set([...Object.keys(a || {}), ...Object.keys(b || {})]);
    ks.forEach(k => { const x = a ? a[k] : undefined, y = b ? b[k] : undefined, p = pre + k;
      if (x && y && typeof x === "object" && typeof y === "object" && !Array.isArray(x) && !Array.isArray(y)) diffKeys(x, y, p + ".", out);
      else if (!same(x, y)) out.push(p); });
    return out;
  }
  // one key at a time, in order: GET the file, change the key, PUT it back. The switch moves at once (optimistic);
  // a failed write puts the file's real state back.
  let recQ = Promise.resolve();
  function recWrite(key, v) {
    if (!SET.saved) return;
    setp(SET.saved, key, v); if (SET.work) setp(SET.work, key, v);
    REC.writing++; REC.lastWrite = Date.now(); recSync(); recNowPaint(); titlebar();
    recQ = recQ.then(async () => {
      if (!REAL) return;
      settingsFlush(); while (SET.saving) await new Promise(r => setTimeout(r, 40));
      const fresh = await API.get("settings");
      const body = fill(clone((fresh && fresh.settings) || {}), SET.defaults); setp(body, key, v);
      const r = await API.call("PUT", "settings", body);
      const pend = SET.work ? diffKeys(SET.saved, SET.work).filter(k => k !== key) : [];   // Settings edits not yet saved
      SET.saved = fill(clone((r && r.settings) || body), SET.defaults);
      const w = clone(SET.saved); pend.forEach(k => setp(w, k, clone(getp(SET.work, k)))); SET.work = w;
      if (r && Array.isArray(r.recorderReads)) SET.reads = r.recorderReads;
    }).then(() => { REC.saveSt = "saved"; }, async e => {
      REC.saveSt = "failed"; REC.saveMsg = friendly(e.message); toast("Recorder switch not saved: " + REC.saveMsg, true);
      SET.timer = 0; await settingsLoad(true);
    }).then(() => {
      REC.writing--; REC.lastWrite = Date.now();
      if (!REAL) applyRec(demoRec()); else if (REC.open) recFetch();
      recSync(); recNowPaint(); titlebar();
      if (S.view === "settings" && !REC.writing) settingsPaint();
    });
  }
  function recFocusables() { const m = $("#recMenu"); return m ? [...m.querySelectorAll("button:not(:disabled), [tabindex]:not([tabindex='-1'])")].filter(x => x.offsetParent !== null) : []; }
  function recOpen(focusFirst) {
    if (REC.open) return;
    REC.open = true; REC.back = document.activeElement;
    const m = recBuild(); document.body.appendChild(m); recPlace();
    recNowPaint(); recSync(); recButton();
    recLoadSettings();
    recFetch();
    REC.poll = setInterval(() => { if (document.visibilityState === "visible") recFetch(); }, 1500);   // only while open
    if (focusFirst) requestAnimationFrame(() => { const f = $("#rmAll"); if (f) f.focus(); });
  }
  function recClose(refocus) {
    if (!REC.open) return;
    REC.open = false; clearInterval(REC.poll); REC.poll = 0; REC.saveSt = "";
    const m = $("#recMenu"); if (m) m.remove();
    recButton();
    if (refocus) $("#tbRec").focus();
  }
  function recInit() {
    const b = $("#tbRec");
    b.onclick = () => REC.open ? recClose(false) : recOpen(viaKey);
    b.addEventListener("keydown", ev => { if (ev.key === "ArrowDown" && !REC.open) { ev.preventDefault(); ev.stopPropagation(); recOpen(true); } });
    // a press anywhere outside closes it (the button toggles itself)
    document.addEventListener("pointerdown", ev => { if (REC.open && !ev.target.closest("#recMenu, #tbRec")) recClose(false); }, true);
    // Esc closes it before anything else sees the key (Settings and the review use Esc too); Tab stays inside while open
    addEventListener("keydown", ev => {
      if (!REC.open) return;
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopImmediatePropagation(); recClose(true); return; }
      if (ev.key === "Tab") {
        const f = recFocusables(); if (!f.length) return;
        const i = f.indexOf(document.activeElement);
        if (i < 0) { ev.preventDefault(); f[0].focus(); }
        else if (ev.shiftKey && i === 0) { ev.preventDefault(); f[f.length - 1].focus(); }
        else if (!ev.shiftKey && i === f.length - 1) { ev.preventDefault(); f[0].focus(); }
        return;
      }
      // keys typed while the menu has focus are for the menu, not the player or the library
      // (no preventDefault: Space / Enter still press the focused switch; in the review Space would otherwise play / pause)
      if (document.activeElement && document.activeElement.closest && document.activeElement.closest("#recMenu")) ev.stopImmediatePropagation();
    }, true);
    addEventListener("resize", recPlace);
  }

  /* ================= UPDATES (2026-12-08, contract "Auto-update") ================= */
  // Jason: "make it look like ... the Discord one ... a little update button ... just make it auto update". The recorder
  // checks GitHub releases, downloads, and installs by itself while idle; this window only shows a small green arrow in the
  // title bar when there is something for him to do: an update that waits for a click (updates.auto off), or this window
  // being older than the installed version (restart it). One "Updated to vX" toast after an update, with What's new.
  const UPD = { st: null, busy: "", timer: 0, poll: 0, err: "" };
  const semv = v => String(v || "").replace(/^v/i, "").split(/[.+-]/).slice(0, 3).map(n => parseInt(n, 10) || 0);
  const vcmp = (a, b) => { const x = semv(a), y = semv(b); for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] - y[i]; return 0; };
  const updAuto = () => (typeof SET !== "undefined" && SET.saved ? getp(SET.saved, "updates.auto") : true) !== false;
  function updAction() {
    const u = UPD.st; if (!u) return null;
    // "waiting" = he clicked Update while a game/recording runs; the recorder applies it when idle (kept 6 h)
    if (u.state === "waiting" && u.latest) return { kind: "apply", label: `Updating after the game…`,
      title: `rift-recorder v${u.latest} installs as soon as nothing is recording and no game is running.` };
    if (u.state === "ready" && u.latest && !updAuto()) return { kind: "apply", label: UPD.busy === "apply" ? "Updating…" : `Update to v${u.latest}`,
      title: `rift-recorder v${u.latest} is downloaded. Click to install it now (the recorder restarts; if a game is running it waits until the game ends).` };
    if (u.reviewVersion && u.current && vcmp(u.current, u.reviewVersion) > 0) return { kind: "restart", label: UPD.busy === "restart" ? "Restarting…" : "Restart to update",
      title: `rift-recorder was updated to v${u.current}; this window still runs v${u.reviewVersion}. Click to reopen it on the new version, on the same view.` };
    return null;
  }
  function updButton() {
    const b = $("#tbUpd"); if (!b) return;
    const a = updAction();
    b.hidden = !a; if (!a) return;
    const html = `<svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true"><path d="M8 2v8.2M4.4 6.8 8 10.4l3.6-3.6" fill="none" stroke="currentColor" stroke-width="1.8"/><path d="M2.6 11.6v2h10.8v-2" fill="none" stroke="currentColor" stroke-width="1.6"/></svg><span>${esc(a.label)}</span>`;
    if (b._h !== html) { b._h = html; b.innerHTML = html; }
    b.title = a.title; b.disabled = !!UPD.busy; b.dataset.kind = a.kind;
  }
  function demoUpd() {
    const k = ST.upd || "none", base = { v: 1, current: "0.2.0", latest: null, state: "none", notes: "", lastCheck: Date.now() - 3 * 3600e3, error: null, appliedFrom: null, appliedAt: null, reviewVersion: "0.2.0" };
    if (k === "ready-manual") return { ...base, latest: "0.3.0", state: "ready", notes: DEMO_NOTES };
    if (k === "restart") return { ...base, current: "0.3.0", state: "applied", notes: DEMO_NOTES, appliedFrom: "0.2.0", appliedAt: 1796790000000 };
    if (k === "applied") return { ...base, current: "0.3.0", reviewVersion: "0.3.0", state: "applied", notes: DEMO_NOTES, appliedFrom: "0.2.0", appliedAt: 1796790000000 + (ST.updSeq || 0) };
    return base;
  }
  const DEMO_NOTES = "## Recorder on/off\nA **Recorder** menu in the title bar: switch recording off, or just League or just Fortnite. Changes apply within a second.\n\n## Fortnite\n- Records each match from the drop to the end, with four audio tracks\n- Your elims, knocks and deaths are marked on the timeline (`D` jumps to the next death)\n- Its own folder and its own space limit\n\n## Also\n- Updates install by themselves while you're not playing\n- A bug and suggestion box (the bug icon in the title bar)";
  async function updFetch() {
    if (!REAL) UPD.st = demoUpd();
    else { try { UPD.st = await API.get("update"); UPD.err = ""; } catch (e) { UPD.st = null; UPD.err = e.status === 404 ? "old" : e.message; } }
    updButton(); updToastOnce();
    if (S.view === "settings" && SET.sec === "updates" && !SET.timer && !SET.saving && !$("#svPane :focus")) settingsPaint();
  }
  function updWatch() {
    updFetch();
    if (!REAL || UPD.timer) return;
    UPD.timer = setInterval(() => { if (document.visibilityState === "visible") updFetch(); }, 10 * 60e3);   // cheap: one local file read
    document.addEventListener("visibilitychange", () => { if (document.visibilityState === "visible") updFetch(); });
  }
  // after an update: once, "Updated to vX" with What's new (remembered per update by appliedAt)
  function updToastOnce() {
    const u = UPD.st; if (!u || u.state !== "applied" || !u.appliedAt || !u.current) return;
    if (vcmp(u.current, u.reviewVersion || u.current) > 0) return;          // this window is still the old one: the arrow says so first
    let seen = null; try { seen = localStorage.getItem("rr.updSeen"); } catch (e) { /* storage off */ }
    if (seen === String(u.appliedAt)) return;
    try { localStorage.setItem("rr.updSeen", String(u.appliedAt)); } catch (e) { /* storage off */ }
    toast(`Updated to v${u.current}`, false, u.notes ? { label: "What's new", fn: whatsNew } : null, 10000);
  }
  async function updClick() {
    const a = updAction(); if (!a || UPD.busy) return;
    if (a.kind === "restart") {
      UPD.busy = "restart"; updButton(); savePos(); settingsFlush();
      if (!REAL) { setTimeout(() => { UPD.busy = ""; ST.upd = "applied"; updFetch(); }, 900); return; }
      try { await API.call("POST", "update/relaunch"); } catch (e) { UPD.busy = ""; updButton(); toast("Couldn't restart this window: " + netMsg(e) + ". Close it and open it again from the tray.", true); }
      return;
    }
    UPD.busy = "apply"; updButton();
    if (!REAL) { setTimeout(() => { UPD.busy = ""; ST.upd = "restart"; updFetch(); }, 900); return; }
    try { await API.call("POST", "update/apply"); }
    catch (e) { UPD.busy = ""; updButton(); toast("Couldn't start the update: " + netMsg(e), true); return; }
    toast(recState() === "recording" || recState() === "finishing" ? `v${UPD.st.latest} installs when this game is saved.` : `Installing v${UPD.st.latest}: the recorder restarts in a few seconds.`);
    // follow it for up to 2 minutes: when the recorder is on the new version, the arrow turns into Restart to update
    const until = Date.now() + 120e3; clearInterval(UPD.poll);
    UPD.poll = setInterval(async () => {
      await updFetch();
      const u = UPD.st;
      if (!u || u.state !== "ready" || Date.now() > until) { clearInterval(UPD.poll); UPD.poll = 0; UPD.busy = ""; updButton(); if (u && u.state === "error") toast("Update failed: " + (u.error || "unknown error"), true); }
    }, 2000);
  }
  // release notes are markdown from GitHub: everything is escaped first, then a few safe forms (headings, lists, bold,
  // code; links show their text only, so nothing in the notes can navigate this window)
  function mdSafe(md) {
    const inline = s => esc(s).replace(/\[([^\]]+)\]\([^)]*\)/g, "$1").replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>").replace(/`([^`]+)`/g, "<code>$1</code>");
    const out = []; let list = false, para = [];
    const flush = () => { if (para.length) { out.push(`<p>${inline(para.join(" "))}</p>`); para = []; } if (list) { out.push("</ul>"); list = false; } };
    String(md || "").replace(/\r/g, "").split("\n").forEach(line => {
      const hd = line.match(/^(#{1,4})\s+(.*)$/), li = line.match(/^\s*[-*+]\s+(.*)$/);
      if (hd) { flush(); out.push(`<h${Math.min(5, hd[1].length + 2)}>${inline(hd[2])}</h${Math.min(5, hd[1].length + 2)}>`); }
      else if (li) { if (para.length) { out.push(`<p>${inline(para.join(" "))}</p>`); para = []; } if (!list) { out.push("<ul>"); list = true; } out.push(`<li>${inline(li[1])}</li>`); }
      else if (!line.trim()) flush();
      else { if (list) { out.push("</ul>"); list = false; } para.push(line.trim()); }
    });
    flush();
    return out.join("");
  }
  function whatsNew() {
    const u = UPD.st || {}; const old = $(".gmodal.wn"); if (old) old.remove();
    const m = h("div", "gmodal wn", `<div class="gbox wnbox" role="dialog" aria-label="What's new"><h3>What's new in v${esc(u.latest && u.state === "ready" ? u.latest : u.current)}</h3>
      <div class="wn-body">${mdSafe(u.notes) || "<p>No release notes.</p>"}</div><div class="gbtns"><button class="btn pri" type="button" id="wnClose">Close</button></div></div>`);
    const close = () => { m.remove(); removeEventListener("keydown", esck, true); };
    const esck = ev => { if (ev.key === "Escape") { ev.preventDefault(); ev.stopImmediatePropagation(); close(); } };
    addEventListener("keydown", esck, true);
    m.addEventListener("pointerdown", ev => { if (ev.target === m) close(); });
    document.body.appendChild(m); $("#wnClose").onclick = close; $("#wnClose").focus();
  }
  // Settings > Updates: the version line
  function updInfoHTML() {
    const u = UPD.st;
    if (!u) return `<div class="upd-info">${UPD.err === "old" ? "This window can't read the update state (it is older than the auto-updater)." : "No update information yet: the recorder writes it when it first checks."}</div>`;
    const ago = u.lastCheck ? Math.round((Date.now() - u.lastCheck) / 60e3) : null, agoTxt = ago == null ? "never" : ago < 2 ? "just now" : ago < 120 ? ago + " min ago" : Math.round(ago / 60) + " h ago";
    const stTxt = { none: "up to date", checking: "checking…", downloading: `downloading v${esc(u.latest || "")}…`, ready: `v${esc(u.latest || "")} downloaded, ${updAuto() ? "installs when nothing is running" : "waiting for your click (green arrow)"}`, applied: "up to date", error: "last check failed: " + esc(u.error || "unknown") }[u.state] || esc(u.state);
    return `<div class="upd-info"><div><span class="mono">v${esc(u.current || "?")}</span> installed${u.reviewVersion && u.reviewVersion !== u.current ? ` · this window <span class="mono">v${esc(u.reviewVersion)}</span>` : ""} · <span class="${u.state === "error" ? "bad" : ""}">${stTxt}</span></div>
      <div class="why">Checked ${agoTxt}.${u.notes ? ` <button class="lnk" type="button" id="updNotes">What's new</button>` : ""}</div></div>`;
  }

  /* ================= FEEDBACK BOX (2026-12-08, contract "Feedback box") ================= */
  // Jason: "a bug report and suggestion box in the app ... one little menu that just has like a little bug icon in like the
  // corner somewhere". A panel from the bug icon in the title bar: Bug / Suggestion, the text, an optional name, diagnostics
  // (built by the exe; "See what's sent" shows exactly that), Send. The draft survives closing and restarts.
  const FB = { open: false, kind: "bug", text: "", name: "", diag: true, diagSet: false, peek: false, state: "", err: "", diagText: null, diagBytes: 0, back: null };
  (() => { try { const d = JSON.parse(localStorage.getItem("rr.fbDraft") || "null"); if (d) Object.assign(FB, { kind: d.kind === "suggestion" ? "suggestion" : "bug", text: String(d.text || ""), name: String(d.name || ""), diag: d.diag !== false, diagSet: !!d.diagSet }); } catch (e) { /* none */ } })();
  const fbSave = () => { try { if (FB.text || FB.name) localStorage.setItem("rr.fbDraft", JSON.stringify({ kind: FB.kind, text: FB.text, name: FB.name, diag: FB.diag, diagSet: FB.diagSet })); else localStorage.removeItem("rr.fbDraft"); } catch (e) { /* storage off */ } };
  const DEMO_DIAG = "rift-recorder diagnostics\nrecorder 0.2.0 · review 0.2.0 · Windows 11 build 26100 · NVIDIA GeForce RTX 4070\n\nsettings.json\n{\"recording\": {\"enabled\": true, \"games\": {\"league\": true, \"fortnite\": true}, \"home\": \"%USERPROFILE%\\\\Videos\\\\Rift Recorder\"}, \"integrations\": {\"alertCommand\": \"\"}}\n\nupdate.json: none, v0.2.0, checked 3 h ago\n\nrecorder.log (last 300 lines)\n21:58:02 league: game window found, queue 420\n21:58:03 recording started: %USERPROFILE%\\Videos\\Rift Recorder\\.recording\\2026-12-08 21-58 Nidalee.mp4\n22:26:40 game ended, postgame…\n22:27:19 saved Nidalee (NA1_5691000001), 2.3 GB\n\nreview.log (last 100 lines)\n22:30:11 opened, library 13 games";
  function fbBuild() {
    const m = h("div", "recmenu fbmenu"); m.id = "fbMenu"; m.setAttribute("role", "dialog"); m.setAttribute("aria-label", "Report a bug or suggest something");
    document.body.appendChild(m); fbPaint(); return m;
  }
  function fbPaint() {
    const m = $("#fbMenu"); if (!m) return;
    // a redraw keeps the focused field and its caret (the diagnostics arrive while he is typing)
    const a = document.activeElement, fid = a && m.contains(a) ? a.id : "", sel = fid && "selectionStart" in a ? [a.selectionStart, a.selectionEnd] : null;
    fbDraw(m);
    if (fid) { const n = $("#" + fid); if (n) { n.focus({ preventScroll: true }); if (sel && n.setSelectionRange) try { n.setSelectionRange(sel[0], sel[1]); } catch (e) { /* not a text field */ } } }
  }
  function fbDraw(m) {
    if (FB.state === "sent") {
      m.innerHTML = `<div class="fb-done"><div class="fb-ok">${ic("check", "#7fd1a0", 22)}</div><div class="rm-title">Thanks! Jason gets this directly.</div>
        <div class="rm-sub" style="padding-left:0">${FB.kind === "bug" ? "If he needs more, he'll ask in Discord." : "Every suggestion gets read."}</div>
        <div class="fb-btns"><button class="btn ghost sm" type="button" id="fbAgain">Send another</button><button class="btn pri sm" type="button" id="fbDone">Close</button></div></div>`;
      $("#fbAgain").onclick = () => { FB.state = ""; fbPaint(); const t = $("#fbText"); if (t) t.focus(); };
      $("#fbDone").onclick = () => fbClose(true);
      return;
    }
    const sending = FB.state === "sending", bug = FB.kind === "bug";
    m.innerHTML = `<div class="fb-head"><div class="rm-title">${bug ? "Report a bug" : "Suggest something"}</div><div class="rm-why">It goes straight to Jason, the developer.</div></div>
      <div class="fb-body">
        <div class="seg fb-kind" role="radiogroup" aria-label="Kind"><button type="button" class="segb${bug ? " on" : ""}" role="radio" aria-checked="${bug}" data-k="bug">${ic("bug", bug ? "#fff" : "#A8A1B8", 13)}Bug</button><button type="button" class="segb${bug ? "" : " on"}" role="radio" aria-checked="${!bug}" data-k="suggestion">${ic("idea", bug ? "#A8A1B8" : "#fff", 13)}Suggestion</button></div>
        <textarea class="inp fb-text" id="fbText" maxlength="4000" aria-label="${bug ? "What happened" : "Your suggestion"}" placeholder="${bug ? "What happened, and what did you expect? The steps to make it happen again help most." : "What would make rift-recorder better for you?"}"${sending ? " disabled" : ""}>${esc(FB.text)}</textarea>
        <div class="fb-count" id="fbCount"></div>
        <input class="inp fb-name" id="fbName" maxlength="80" placeholder="Your name or Discord (optional)" aria-label="Your name or Discord (optional)" value="${esc(FB.name)}"${sending ? " disabled" : ""}>
        <div class="fb-diag"><button type="button" class="qb fb-check${FB.diag ? " on" : ""}" id="fbDiag" role="checkbox" aria-checked="${FB.diag}"><i class="box">${FB.diag ? ic("check", "#fff", 11) : ""}</i><span><b>Attach diagnostics</b><small>Versions, settings and the last log lines: your user name is removed.</small></span></button>
          <button type="button" class="lnk fb-peek" id="fbPeek" aria-expanded="${FB.peek}">${FB.peek ? "Hide what's sent" : "See what's sent"}</button></div>
        ${FB.peek ? `<div class="fb-pre-wrap"><pre class="fb-pre" id="fbPre" tabindex="0">${FB.diagText == null ? "Loading…" : esc(FB.diagText)}</pre><div class="fb-bytes">${FB.diagText == null ? "" : FB.diag ? `${(FB.diagBytes / 1024).toFixed(1)} KB, attached as a text file` : "Not attached (the box above is off)"}</div></div>` : ""}
        ${FB.state === "failed" ? `<div class="fb-err" role="alert"><b>Not sent:</b> ${esc(FB.err)}<div class="fb-btns"><button class="btn ghost sm" type="button" id="fbCopy">Copy to clipboard</button></div></div>` : ""}
      </div>
      <div class="rm-foot fb-foot"><span>${sending ? "Sending…" : `<kbd>Ctrl</kbd> <kbd>Enter</kbd> sends · <kbd>Esc</kbd> closes, the text is kept`}</span>
        <button class="btn pri" type="button" id="fbSend"${sending || !FB.text.trim() ? " disabled" : ""}>${sending ? "Sending…" : FB.state === "failed" ? "Retry" : "Send"}</button></div>`;
    m.querySelectorAll(".fb-kind .segb").forEach(b => b.onclick = () => { FB.kind = b.dataset.k; if (!FB.diagSet) FB.diag = FB.kind === "bug"; fbSave(); fbPaint(); const t = $("#fbText"); if (t) t.focus(); });
    const t = $("#fbText"), cnt = () => { const n = t.value.length; $("#fbCount").textContent = n > 3500 ? `${n} / 4000` : ""; };
    t.oninput = () => { FB.text = t.value; fbSave(); cnt(); const s = $("#fbSend"); if (s) s.disabled = !FB.text.trim() || FB.state === "sending"; };
    t.onkeydown = ev => { if (ev.key === "Enter" && (ev.ctrlKey || ev.metaKey)) { ev.preventDefault(); fbSend(); } };
    cnt();
    $("#fbName").oninput = ev => { FB.name = ev.target.value; fbSave(); };
    $("#fbDiag").onclick = () => { FB.diag = !FB.diag; FB.diagSet = true; fbSave(); fbPaint(); $("#fbDiag").focus(); };
    $("#fbPeek").onclick = () => { FB.peek = !FB.peek; fbPaint(); $("#fbPeek").focus(); if (FB.peek) fbDiagLoad(); };
    $("#fbSend").onclick = fbSend;
    const c = $("#fbCopy"); if (c) c.onclick = fbCopy;
  }
  async function fbDiagLoad() {
    if (FB.diagText != null) return;
    if (!REAL) { FB.diagText = DEMO_DIAG; FB.diagBytes = DEMO_DIAG.length; fbPaint(); return; }
    try { const r = await API.get("feedback/diagnostics"); FB.diagText = String((r && r.text) || ""); FB.diagBytes = +(r && r.bytes) || FB.diagText.length; }
    catch (e) { FB.diagText = "Couldn't build the diagnostics: " + e.message; FB.diagBytes = 0; }
    if (FB.open && FB.state !== "sent") { const pre = $("#fbPre"); if (pre) fbPaint(); }
  }
  async function fbSend() {
    if (FB.state === "sending" || !FB.text.trim()) return;
    FB.state = "sending"; FB.err = ""; fbPaint();
    const body = { kind: FB.kind, text: FB.text.slice(0, 4000), diagnostics: !!FB.diag };
    if (FB.name.trim()) body.name = FB.name.trim().slice(0, 80);
    let err = "";
    if (!REAL) { await new Promise(r => setTimeout(r, 500)); if (ST.fb === "failed") err = "the feedback server didn't answer in 15 s. Check your internet connection."; }
    else {
      try { const r = await API.call("POST", "feedback", body); if (!r || r.ok !== true) err = (r && r.error) || "unknown error"; }
      catch (e) { err = e.status === 429 ? (e.message && !/^HTTP/.test(e.message) ? e.message : "too many reports from this PC in the last hour. Try again later.") : netMsg(e); }
    }
    if (err) { FB.state = "failed"; FB.err = err; }
    else { FB.state = "sent"; FB.text = ""; FB.diagSet = false; FB.diag = FB.kind === "bug"; fbSave(); }
    if (FB.open) { fbPaint(); const f = $(FB.state === "sent" ? "#fbDone" : "#fbSend"); if (f) f.focus(); }
    else if (FB.state === "sent") toast("Feedback sent. Thanks!"); else toast("Feedback not sent: " + err + " Your text is kept.", true);
  }
  async function fbCopy() {
    const txt = `[${FB.kind}] ${FB.name ? "from " + FB.name + "\n" : ""}${FB.text}${FB.diag && FB.diagText ? "\n\n---- diagnostics ----\n" + FB.diagText : ""}`;
    try { await navigator.clipboard.writeText(txt); toast("Copied: paste it to Jason in Discord."); }
    catch (e) { const ta = h("textarea"); ta.value = txt; document.body.appendChild(ta); ta.select(); try { document.execCommand("copy"); toast("Copied: paste it to Jason in Discord."); } catch (e2) { toast("Couldn't copy: select the text and press Ctrl+C.", true); } ta.remove(); }
  }
  function fbPlace() {
    const m = $("#fbMenu"), b = $("#tbFb"); if (!m || !b) return;
    const r = b.getBoundingClientRect();
    m.style.right = Math.max(8, Math.round(innerWidth - r.right - 60)) + "px"; m.style.top = Math.round(r.bottom + 6) + "px";
    m.style.maxHeight = (innerHeight - r.bottom - 16) + "px";
  }
  function fbOpen() {
    if (FB.open) return;
    recClose(false);
    FB.open = true; FB.back = document.activeElement; if (FB.state === "sent") FB.state = "";
    fbBuild(); fbPlace(); $("#tbFb").classList.add("open"); $("#tbFb").setAttribute("aria-expanded", "true");
    if (FB.diag || FB.peek) fbDiagLoad();
    requestAnimationFrame(() => { const t = $("#fbText"); if (t) { t.focus(); t.setSelectionRange(t.value.length, t.value.length); } });
  }
  function fbClose(refocus) {
    if (!FB.open) return;
    FB.open = false; const m = $("#fbMenu"); if (m) m.remove();
    $("#tbFb").classList.remove("open"); $("#tbFb").setAttribute("aria-expanded", "false");
    if (FB.state === "sent") FB.state = "";
    if (refocus) $("#tbFb").focus();
  }
  function fbInit() {
    $("#tbFb").onclick = () => FB.open ? fbClose(false) : fbOpen();
    $("#tbUpd").onclick = updClick;
    document.addEventListener("pointerdown", ev => { if (FB.open && !ev.target.closest("#fbMenu, #tbFb") && !ev.target.closest(".toast")) fbClose(false); }, true);
    addEventListener("keydown", ev => {
      if (!FB.open) return;
      if (ev.key === "Escape") { ev.preventDefault(); ev.stopImmediatePropagation(); fbClose(true); return; }
      const m = $("#fbMenu");
      if (ev.key === "Tab" && m) {
        const f = [...m.querySelectorAll("button:not(:disabled), textarea:not(:disabled), input:not(:disabled), [tabindex='0']")];
        const i = f.indexOf(document.activeElement);
        if (i < 0) { ev.preventDefault(); f[0].focus(); } else if (ev.shiftKey && i === 0) { ev.preventDefault(); f[f.length - 1].focus(); } else if (!ev.shiftKey && i === f.length - 1) { ev.preventDefault(); f[0].focus(); }
        return;
      }
      if (document.activeElement && document.activeElement.closest && document.activeElement.closest("#fbMenu")) ev.stopImmediatePropagation();
    }, true);
    addEventListener("resize", fbPlace);
  }

  /* ================= CLIPS (2026-12-09, contract CONTRACT-clips.md) ================= */
  // Jason: "i want to be able to clip moments ... make clips from the vods". After a game he opens the recording, picks a
  // moment, trims it, saves a clip he and his friends paste straight into Discord. Clip mode (C or the scissors) puts
  // two gold handles on the seek bar and swaps the analysis timeline for a zoomed trim strip (a filmstrip of the window
  // around the clip, the events in it, big handles), and the right column's tabs for the clip's form (title, sound, size,
  // Save). Gold = "things you keep" (the Kept star's colour), free since the F3 marks are gone. Times here are the
  // player's S.t (video seconds + clipStart); the API takes media seconds (video.currentTime) = S.t - clipStart().
  // (no Discord-limit note: Jason 2026-12-09 "remove"; the size is shown plain. Sizes in binary MB, like Explorer.)
  const CLIP_MIN = 1, CLIP_MAX = 600;
  const CL = { on: false, a: 0, b: 0, audio: "mix", title: "", auto: true, est: null, estKey: "", estErr: "", estT: 0, estSeq: 0,
    saving: false, err: "", w0: 0, w1: 0, W: 0, drag: null, prevT: null, list: null, listErr: "", sel: null, built: false, headPx: -1 };
  const fmtBytes = n => n == null || !isFinite(n) ? "–" : n < 1024 * 1024 ? Math.max(1, Math.round(n / 1024)) + " KB"
    : n < 100 * 1024 * 1024 ? (n / 1048576).toFixed(1) + " MB" : n < 1024 ** 3 ? Math.round(n / 1048576) + " MB" : (n / 1024 ** 3).toFixed(2) + " GB";
  const tenths = t => { const g = Math.max(0, t), s = Math.floor(g); return m_ss(s) + "." + Math.floor((g - s) * 10); };
  const clipLen = () => CL.b - CL.a;
  const media = t => Math.round((t - clipStart()) * 1000) / 1000;
  const UIC = {
    scissors: (s = 16) => `<svg viewBox="0 0 16 16" width="${s}" height="${s}" aria-hidden="true"><circle cx="4.2" cy="4.4" r="2.3" fill="none" stroke="currentColor" stroke-width="1.4"/><circle cx="4.2" cy="11.6" r="2.3" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M6.1 5.6 14.5 12.4M6.1 10.4 14.5 3.6" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>`,
    copy: '<svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true"><rect x="5.2" y="5.2" width="8.3" height="8.3" rx="1.2" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M10.8 5.2V3.7c0-.7-.5-1.2-1.2-1.2H3.7c-.7 0-1.2.5-1.2 1.2v5.9c0 .7.5 1.2 1.2 1.2h1.5" fill="none" stroke="currentColor" stroke-width="1.4"/></svg>',
    folder: '<svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true"><path d="M1.8 4.2c0-.7.5-1.2 1.2-1.2h3.2l1.5 1.6H13c.7 0 1.2.5 1.2 1.2v6.3c0 .7-.5 1.2-1.2 1.2H3c-.7 0-1.2-.5-1.2-1.2z" fill="none" stroke="currentColor" stroke-width="1.4"/></svg>',
    trash: '<svg viewBox="0 0 16 16" width="15" height="15" aria-hidden="true"><path d="M2.8 4.3h10.4M6.3 4.3V2.8h3.4v1.5M4.2 4.3l.7 9h6.2l.7-9" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/></svg>',
    play: '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M4.5 2.8v10.4L13 8z" fill="currentColor"/></svg>',
    game: '<svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true"><path d="M2 3.5h12v9H2z" fill="none" stroke="currentColor" stroke-width="1.3"/><path d="M6.5 6v4l3.5-2z" fill="currentColor"/></svg>',
  };

  // ---- the API (real mode) or an in-page stand-in (demo states for screenshots)
  const DEMO_CLIPS = [
    { name: "2026-11-26 21-17 Rengar Triple kill 17m59.mp4", title: "Triple kill 17m59", bytes: 31_800_000, seconds: 24.6, created: 1796849400, source: "NA1_4000001310", game: "league", champion: "Rengar", _thumb: "demo/media/frame-1079.jpg" },
    { name: "2026-11-26 21-17 Rengar Kill on Amumu 24m06.mp4", title: "Kill on Amumu 24m06", bytes: 8_600_000, seconds: 6.8, created: 1796849100, source: "NA1_4000001310", game: "league", champion: "Rengar", _thumb: "demo/media/frame-1446.jpg" },
    { name: "2026-11-26 20-31 Nidalee Baron steal 28m40.mp4", title: "Baron steal 28m40", bytes: 26_200_000, seconds: 20, created: 1796845200, source: "DEMO_0", game: "league", champion: "Nidalee", _thumb: "demo/media/frame-846.jpg" },
    { name: "2026-11-25 19-05 Fortnite 2 elims 10m55.mp4", title: "2 elims 10m55", bytes: 22_400_000, seconds: 18, created: 1796760000, source: "2026-11-25 19-05 Fortnite", game: "fortnite", champion: "Fortnite", _thumb: "" },
    { name: "2026-11-24 22-10 Nidalee Outplay in river 9m12.mp4", title: "Outplay in river 9m12", bytes: 38_100_000, seconds: 29.9, created: 1796674200, source: "DEMO_1", game: "league", champion: "Nidalee", _thumb: "demo/media/frame-491.jpg" },
  ];
  const clipApi = {
    async estimate(id, start, end, audio) {
      if (REAL) return API.get(`clip/${enc(id)}/estimate?start=${start}&end=${end}&audio=${enc(audio)}`);
      await new Promise(r => setTimeout(r, 120));
      const n = (G.audioTracks || []).length, per = audio === "all" ? Math.max(1, n) : 1;
      return { bytes: Math.round((end - start) * (1_290_000 + per * 24_000) + 60_000), videoStart: Math.floor(start) };
    },
    async save(id, body) {
      if (REAL) return API.call("POST", "clip/" + enc(id), body);
      await new Promise(r => setTimeout(r, 900));
      const champ = G.fortnite ? "Fortnite" : G.champion, name = `${String(G.date || "2026-11-26 21:17").replace(":", "-")} ${champ} ${body.title || "clip"}.mp4`;
      const c = { name, title: body.title, bytes: (await this.estimate(id, body.start, body.end, body.audio)).bytes, seconds: body.end - body.start, created: Math.floor(Date.now() / 1000), source: G.id, game: G.fortnite ? "fortnite" : "league", champion: champ, _thumb: G.video && G.video.posters ? Object.values(G.video.posters)[0] : "" };
      DEMO_CLIPS.unshift(c); return { ok: true, clip: c };
    },
    async list() { if (REAL) return API.get("clips"); return ST.clips === "empty" ? [] : DEMO_CLIPS.slice(); },
    async act(name, what) { if (REAL) return API.call("POST", `clips/${enc(name)}/${what}`); return { ok: true }; },
    async del(name) {
      if (REAL) return API.call("DELETE", "clips/" + enc(name));
      const i = DEMO_CLIPS.findIndex(c => c.name === name); if (i >= 0) DEMO_CLIPS.splice(i, 1); return { ok: true };
    },
  };
  const clipSrc = c => REAL ? "../media/clip/" + enc(c.name) : (c._thumb ? "" : "");
  async function clipsLoad() {
    try { const l = await clipApi.list(); CL.list = Array.isArray(l) ? l : []; CL.listErr = ""; }
    catch (e) { CL.listErr = e.status === 404 ? "old" : netMsg(e); if (!CL.list) CL.list = null; }
    return CL.list;
  }

  // ---- the title it starts with: what happened in the range, and when (game clock). The file name already carries the
  // date and the champion ("2026-11-26 21-17 Rengar Triple kill 17m59.mp4"), so the title doesn't repeat them; ":" can't
  // be in a Windows file name, so the time reads 17m59.
  const MULTI = ["", "Kill", "Double kill", "Triple kill", "Quadra kill", "Penta kill"];
  const gTime = s => { s = Math.max(0, Math.floor(s)); return Math.floor(s / 60) + "m" + String(s % 60).padStart(2, "0"); };
  function clipAutoTitle() {
    const evs = (G.events || []).filter(e => e.t >= CL.a - 0.5 && e.t <= CL.b + 0.5);
    if (G.fortnite) {
      const hasCred = evs.some(e => typeof e.credited === "boolean");
      const el = hasCred ? evs.filter(e => e.credited === true) : evs.filter(e => e.kind === "kill");
      if (el.length) return `${el.length === 1 ? "Elim" : el.length + " elims"} ${gTime(el[0].game_s)}`;
      const kn = evs.filter(e => e.kind === "knock"); if (kn.length) return `${kn.length === 1 ? "Knock" : kn.length + " knocks"} ${gTime(kn[0].game_s)}`;
      const d = evs.find(e => e.kind === "death" || e.kind === "knocked"); if (d) return `${d.kind === "death" ? "Death" : "Knocked"} ${gTime(d.game_s)}`;
      return `Clip ${gTime(gsOf(CL.a))}`;
    }
    const kills = evs.filter(e => e.kind === "kill");
    // League's multikills: each kill within 10 s of the one before (a penta allows 30 s after the quadra)
    let best = [], run = [];
    kills.forEach(k => { const last = run[run.length - 1]; run = last && k.t - last.t <= (run.length === 4 ? 30 : 10) ? run.concat(k) : [k]; if (run.length > best.length) best = run; });
    if (best.length >= 2) return `${MULTI[Math.min(5, best.length)]} ${gTime(best[0].game_s)}`;
    if (kills.length >= 2) return `${kills.length} kills ${gTime(kills[0].game_s)}`;
    if (kills.length === 1) { const v = evChamp(kills[0]); return `${v ? "Kill on " + v : "Kill"} ${gTime(kills[0].game_s)}`; }
    const ob = evs.find(e => e.kind === "objective" && e.ours) || evs.find(e => e.kind === "objective");
    if (ob) return `${ob.ours === false ? "Enemy " + ob.label.toLowerCase() : ob.label} ${gTime(ob.game_s)}`;
    const as = evs.filter(e => e.kind === "assist"); if (as.length) return `${as.length === 1 ? "Assist" : as.length + " assists"} ${gTime(as[0].game_s)}`;
    const d = evs.find(e => e.kind === "death"); if (d) return `${d.label} ${gTime(d.game_s)}`;
    return `Clip ${gTime(gsOf(CL.a))}`;
  }
  // what the recorder will name the file (contract: "<YYYY-MM-DD HH-MM> <Champion|Fortnite> <name>.mp4", Windows-invalid
  // characters dropped, max 80, empty = "clip m-ss")
  const fileSafe = t => String(t || "").replace(/[<>:"/\\|?*\u0000-\u001f]/g, "").trim().slice(0, 80).trim();
  function clipFileName() {
    const row = openRow(), rec = row && row.sidecar && row.sidecar.recorded ? row.sidecar.recorded : String(G.date || "").replace(/ (\d\d):(\d\d)$/, " $1-$2");
    const g = Math.max(0, Math.floor(gsOf(CL.a)));
    return [rec, G.fortnite ? "Fortnite" : G.champion, fileSafe(CL.title) || `clip ${Math.floor(g / 60)}-${String(g % 60).padStart(2, "0")}`];
  }

  // ---- the audio choice: Mix, one track, or all (non-silent) tracks; starts as what he is listening to now
  function clipAudioOpts() {
    const tr = (G.audioTracks || [{ id: 1, name: "Mix" }]);
    const o = [{ v: "mix", label: "Mix", why: "Everything as you heard it, on one track: plays the same in Discord and everywhere." }];
    tr.filter(t => t.id !== 1 && t.name !== "Mix").forEach(t => o.push({ v: t.id, label: t.name + " only",
      why: t.name === "Game" ? "Only the game's sound: no voice chat, no music." : `Only the ${t.name} track.` }));
    if (tr.length > 1) o.push({ v: "all", label: "All tracks", why: "Every track kept separately, Mix first, for editing later. Discord and most players only play the first (Mix)." });
    return o;
  }
  function clipDefaultAudio() {
    const picked = (G.audioTracks || []).filter(t => t.name !== "Mix" && S.audio.has(t.name));
    return !S.audio.has("Mix") && picked.length === 1 ? picked[0].id : "mix";
  }

  // ---- open / close
  // C (or the scissors) at the playhead: 20 s before to 10 s after (contract). Right after a jump to an event (a click on a
  // kill plays its lead-in), C clips that event instead: 15 s before to 5 s after, like "Clip this".
  function clipFromKey() {
    if (S.jumpT != null && S.jumpLead != null && S.t >= S.jumpT - S.jumpLead - 1 && S.t <= S.jumpT + 6) {
      const e = (G.events || []).reduce((best, x) => Math.abs(x.t - S.jumpT) < 3.5 && (!best || Math.abs(x.t - S.jumpT) < Math.abs(best.t - S.jumpT)) ? x : best, null);
      if (e) return clipEvent(e);
    }
    clipOpen(S.t - 20, S.t + 10, false);
  }
  function clipEvent(e) { evPopHide(true); clipOpen(e.t - 15, e.t + 5, true); }
  function clipOpen(a, b, preview) {
    if (!G || S.view !== "review") return;
    if (draftOpen()) return;
    if (S.editing) endNote(false);
    const [lo, hi] = span(), want = b - a;
    if (a < lo) { b = Math.min(hi, b + (lo - a)); a = lo; }
    if (b > hi) { a = Math.max(lo, a - (b - hi)); b = hi; }
    if (b - a < CLIP_MIN) { toast("This recording is too short to clip.", true); return; }
    Object.assign(CL, { on: true, a, b, audio: clipDefaultAudio(), auto: true, est: null, estKey: "", estErr: "", saving: false, err: "", w0: 0, w1: 0, built: false, prevT: null });
    CL.title = clipAutoTitle();
    if (want > b - a + 0.5) { /* clamped at the start or end of the recording: nothing to say, the handles show it */ }
    clipWindow(true);
    PL().classList.add("clipping"); $("#app").classList.add("clipping");
    transport(); clipPanel(); clipForm(); seekClipPaint();
    if (preview || S.t < a - 0.05 || S.t > b) { S.backT = S.t; seek(a); if (preview && REAL && !S.playing) togglePlay(); }
    clipEstimate(0);
    requestAnimationFrame(() => { const t = $("#cfTitle"); if (t && !viaKey) t.blur(); });
  }
  function clipClose() {
    if (!CL.on) return;
    CL.on = false; CL.drag = null; clearTimeout(CL.estT); CL.estSeq++; CL.gen = (CL.gen || 0) + 1;
    PL().classList.remove("clipping"); $("#app").classList.remove("clipping");
    fsStop();
    const p = $("#clipPanel"); if (p) p.innerHTML = ""; const f = $("#clipForm"); if (f) f.innerHTML = "";
    seekClipPaint();
    if (S.view === "review" && G) { transport(); afterLayout(); }
  }

  // ---- the trim strip's window: the clip with room either side (at least 15 s, or 3/4 of its length), kept until the
  // clip nears an edge or gets lost in it; the wheel zooms around the pointer
  function clipWindow(force) {
    const [lo, hi] = span(), len = clipLen(), pad = Math.max(15, len * 0.75);
    if (!force && CL.w1 > CL.w0) {
      const W = CL.w1 - CL.w0, m = W * 0.05;
      if (CL.a >= CL.w0 + m && CL.b <= CL.w1 - m && len >= W * 0.1) return false;
    }
    let w0 = CL.a - pad, w1 = CL.b + pad;
    if (w0 < lo) { w1 = Math.min(hi, w1 + (lo - w0)); w0 = lo; }
    if (w1 > hi) { w0 = Math.max(lo, w0 - (w1 - hi)); w1 = hi; }
    CL.w0 = w0; CL.w1 = Math.max(w0 + 2, w1);
    return true;
  }
  function clipZoom(f, atT) {
    const [lo, hi] = span(), W = CL.w1 - CL.w0, nw = Math.max(Math.max(6, clipLen() * 1.08), Math.min(hi - lo, W * f));
    if (Math.abs(nw - W) < 0.01) return;
    const c = atT != null ? atT : (CL.a + CL.b) / 2, k = (c - CL.w0) / W;
    let w0 = c - k * nw, w1 = w0 + nw;
    if (w0 < lo) { w1 += lo - w0; w0 = lo; } if (w1 > hi) { w0 -= w1 - hi; w1 = hi; }
    // the clip stays in view: zooming in never pushes a handle out of the strip
    if (CL.a < w0) { w1 -= w0 - CL.a; w0 = CL.a; } if (CL.b > w1) { w0 += CL.b - w1; w1 = CL.b; }
    CL.w0 = Math.max(lo, w0); CL.w1 = Math.min(hi, w1);
    clipStrip();
  }

  // ---- changing the range: a = in, b = out. Dragging one handle never moves the other: it stops 1 s from it, or where
  // the clip would pass 10 minutes.
  function clipSetEdge(which, t) {
    const [lo, hi] = span();
    if (which === "a") CL.a = Math.max(lo, Math.max(CL.b - CLIP_MAX, Math.min(CL.b - CLIP_MIN, t)));
    else CL.b = Math.min(hi, Math.min(CL.a + CLIP_MAX, Math.max(CL.a + CLIP_MIN, t)));
  }
  // I / O at the playhead: the other end gives way when needed (an in after the out keeps the clip's length)
  function clipKeySet(which) {
    const [lo, hi] = span(), t = S.t, len = clipLen();
    if (which === "a") { CL.a = Math.max(lo, Math.min(t, hi - CLIP_MIN)); if (CL.b - CL.a < CLIP_MIN) CL.b = Math.min(hi, CL.a + len); if (CL.b - CL.a > CLIP_MAX) CL.b = CL.a + CLIP_MAX; if (CL.b - CL.a < CLIP_MIN) CL.b = CL.a + CLIP_MIN; }
    else { CL.b = Math.min(hi, Math.max(t, lo + CLIP_MIN)); if (CL.b - CL.a < CLIP_MIN) CL.a = Math.max(lo, CL.b - len); if (CL.b - CL.a > CLIP_MAX) CL.a = CL.b - CLIP_MAX; if (CL.b - CL.a < CLIP_MIN) CL.a = CL.b - CLIP_MIN; }
    clipChanged(true);
    const el = $(which === "a" ? "#cpIn" : "#cpOut"); if (el) { el.classList.remove("flash"); void el.offsetWidth; el.classList.add("flash"); }
  }
  // after any change: positions now; the window, the size and the title once the hand is off the mouse
  function clipChanged(settled) {
    seekClipPaint(); clipPaintRange(); clipReadouts();
    if (!settled) return;
    if (CL.auto) { CL.title = clipAutoTitle(); const t = $("#cfTitle"); if (t && t.value !== CL.title) t.value = CL.title; clipFileLine(); }
    clipInList();
    if (clipWindow(false)) clipStrip();
    clipEstimate();
  }

  // ---- size: GET /estimate, debounced; the old number stays (dimmed) while a new one is on its way, so nothing jumps
  function clipEstimate(ms) {
    clearTimeout(CL.estT);
    const key = `${media(CL.a)}|${media(CL.b)}|${CL.audio}`;
    if (key === CL.estKey && CL.est != null) return;
    const box = $("#cfSize"); if (box) box.classList.add("pending");
    CL.estT = setTimeout(async () => {
      const seq = ++CL.estSeq;
      try {
        const r = await clipApi.estimate(G.id, media(CL.a), media(CL.b), String(CL.audio));
        if (seq !== CL.estSeq || !CL.on) return;
        CL.est = r && isFinite(r.bytes) ? +r.bytes : null; CL.estKey = key; CL.estErr = "";
      } catch (e) {
        if (seq !== CL.estSeq || !CL.on) return;
        CL.est = null; CL.estKey = ""; CL.estErr = e.status === 404 ? "this rift-review can't estimate yet" : e.status === 400 ? (e.message || "bad range") : "size unknown";
      }
      clipSizePaint();
    }, ms == null ? 280 : ms);
  }

  // ---- save
  async function clipSave() {
    if (!CL.on || CL.saving) return;
    const t = $("#cfTitle"); if (t) CL.title = t.value;
    CL.saving = true; CL.err = ""; clipFormState();
    const body = { start: media(CL.a), end: media(CL.b), audio: CL.audio, title: CL.title.trim() };
    let r; const gen = CL.gen;
    try { r = await clipApi.save(G.id, body); }
    catch (e) {
      CL.saving = false;
      CL.err = e.status === 409 ? "Another clip is still being saved. Wait a moment, then press Save again."
        : e.status === 400 ? "Can't save this clip: " + (e.message || "the range isn't valid") + "."
        : e.status === 404 ? "This rift-review can't save clips yet (it needs the update with clips)."
        : /failed to fetch|networkerror|load failed/i.test(String(e.message)) ? "Couldn't save the clip: rift-review isn't answering (close and reopen it)."
        : "Couldn't save the clip: " + (e.message || "unknown error") + ".";
      if (CL.on && CL.gen === gen) clipFormState();
      return;
    }
    const c = (r && r.clip) || null;
    if (c) { CL.list = [c].concat((CL.list || []).filter(x => x.name !== c.name)); CL.sel = c.name; }
    if (CL.gen === gen) clipClose(); else CL.saving = false; // a new clip was started meanwhile: leave it open
    clipSavedToast(c);
  }
  function clipSavedToast(c) {
    if (!c) { toast("Clip saved."); return; }
    toast(`Clip saved: ${c.title || c.name}`, false, [
      { label: "Copy for Discord", icon: UIC.copy, pri: true, fn: () => clipCopy(c) },
      { label: "Show in folder", icon: UIC.folder, fn: () => clipReveal(c) },
    ], 12000, `${m_ss(c.seconds || 0)} · ${fmtBytes(c.bytes)}`);
  }
  async function clipCopy(c) {
    try { const r = await clipApi.act(c.name, "copy"); if (r && r.ok === false) throw new Error(r.error || "not copied"); toast("Copied: paste it in Discord", false, null, 4000, "Ctrl+V in a Discord message attaches the file"); }
    catch (e) { toast(e.status === 404 ? "That clip isn't in the Clips folder any more." : "Couldn't copy the clip: " + netMsg(e), true); if (e.status === 404) clipsRefresh(); }
  }
  async function clipReveal(c) {
    try { await clipApi.act(c.name, "reveal"); }
    catch (e) { toast(e.status === 404 ? "That clip isn't in the Clips folder any more." : "Couldn't open the folder: " + netMsg(e), true); if (e.status === 404) clipsRefresh(); }
  }

  // ---- loop: crossing the out point while playing goes back to the in point; play at (or just past) the out point starts
  // the clip again. Seeking away by hand is never pulled back.
  function clipLoopStep() {
    if (!CL.on || CL.drag) { CL.prevT = S.t; return; }
    const p = CL.prevT; CL.prevT = S.t;
    if (p != null && p < CL.b - 0.01 && S.t >= CL.b - 0.01 && S.t - p < 1.5) { seek(CL.a); CL.prevT = CL.a; }
  }

  /* ---- the seek bar: a gold band with a handle at each end (contract: "two handles on the seek bar") ---- */
  function seekClipPaint() {
    const o = $("#seek .sk-clip"); if (!o) return;
    o.hidden = !CL.on; if (!CL.on) return;
    const pa = spanPct(CL.a), pb = spanPct(CL.b);
    o.querySelector(".skc-dim.l").style.width = pa;
    o.querySelector(".skc-dim.r").style.left = pb;
    const band = o.querySelector(".skc-band"); band.style.left = pa; band.style.width = `calc(${pb} - ${pa})`;
    o.querySelector(".skh.in").style.left = pa; o.querySelector(".skh.out").style.left = pb;
  }

  // handle drags (seek bar and trim strip): the video follows the handle frame by frame, so he sees exactly where it cuts;
  // paused it stays on that frame; if it was playing it plays on from the in point (or 3 s before the out point)
  function startHandleDrag(ev, which, el, tOf) {
    ev.preventDefault(); ev.stopPropagation(); evPopHide(true);
    try { el.setPointerCapture(ev.pointerId); } catch (e) { /* synthetic */ }
    const was = S.playing; if (was) togglePlay();
    const x0 = ev.clientX, a0 = CL.a, b0 = CL.b, t0 = tOf(ev.clientX);
    CL.drag = { which, was }; document.body.classList.add("cdrag"); PL().classList.add("cdragging");
    const hd = el.closest(".cp-strip, #seek"); if (hd) hd.classList.add("dragging-" + which);
    const move = e => {
      if (which === "ab") {                           // the band: both ends move together
        const [lo, hi] = span(), d = Math.max(lo - a0, Math.min(hi - b0, tOf(e.clientX) - t0));
        CL.a = a0 + d; CL.b = b0 + d; scrubTo(CL.a);
      } else { clipSetEdge(which, tOf(e.clientX)); scrubTo(CL[which]); }
      clipChanged(false); clipHeadPaint(true);
    };
    const end = () => {
      el.removeEventListener("pointermove", move); el.removeEventListener("pointerup", end); el.removeEventListener("pointercancel", end);
      document.body.classList.remove("cdrag"); PL().classList.remove("cdragging"); if (hd) hd.classList.remove("dragging-" + which);
      CL.drag = null; vsPend = null;
      if (Math.abs(ev.clientX - x0) < 1 && which === "ab") { seek(t0); } // a click on the band's grip = seek there
      else if (was) { seek(which === "b" ? Math.max(CL.a, CL.b - 3) : CL.a); togglePlay(); }
      else seek(which === "ab" ? CL.a : CL[which]);
      CL.prevT = S.t; clipChanged(true); savePos();
    };
    el.addEventListener("pointermove", move); el.addEventListener("pointerup", end); el.addEventListener("pointercancel", end);
    move(ev);
  }

  /* ---- the trim strip (in the analysis timeline's place) ---- */
  function clipPanel() {
    const P = $("#clipPanel"); if (!P) return;
    P.innerHTML = `
      <div class="cp-lab"><span class="cp-cap">${UIC.scissors(13)}Clip</span><span class="cp-len mono" id="cpLen"></span><span class="cp-range mono" id="cpRange"></span></div>
      <div class="cp-ruler" id="cpRuler"></div>
      <div class="cp-strip" id="cpStrip">
        <div class="cp-film" id="cpFilm"></div>
        <i class="cp-dim l" id="cpDimL"></i><i class="cp-dim r" id="cpDimR"></i>
        <div class="cp-box" id="cpBox"><i class="cp-grip" title="Drag to move the whole clip"></i></div>
        <b class="cp-h in" data-h="a" title="In: drag to trim the start (I sets it at the playhead)"><span class="cp-ht" id="cpHtA"></span></b>
        <b class="cp-h out" data-h="b" title="Out: drag to trim the end (O sets it at the playhead)"><span class="cp-ht" id="cpHtB"></span></b>
        <i class="cp-head" id="cpHead"></i>
      </div>
      <div class="cp-evlab">Events</div>
      <div class="cp-ev" id="cpEv"></div>
      <div class="cp-bar">
        <button class="cpb" id="cpIn" type="button" title="Set the start at the playhead (I)"><kbd>I</kbd>In <b class="mono" id="cpInT"></b></button>
        <button class="cpb" id="cpOut" type="button" title="Set the end at the playhead (O)"><kbd>O</kbd>Out <b class="mono" id="cpOutT"></b></button>
        <button class="cpb play" id="cpPlay" type="button" title="Play the clip from its start; it loops until you save or cancel">${UIC.play}Play clip</button>
        <span class="cp-hint">Drag the gold handles. <kbd>,</kbd> <kbd>.</kbd> step one frame, the wheel zooms.</span>
        <span class="cp-zoom"><button class="cpb sq" id="cpZo" type="button" title="Zoom out (wheel down)">−</button><button class="cpb sq" id="cpZi" type="button" title="Zoom in (wheel up)">+</button></span>
      </div>`;
    const strip = $("#cpStrip"), tOf = x => { const r = strip.getBoundingClientRect(); return CL.w0 + Math.max(0, Math.min(1, (x - r.left) / r.width)) * (CL.w1 - CL.w0); };
    strip.addEventListener("pointerdown", ev => {
      if (ev.button !== 0) return;
      const hnd = ev.target.closest(".cp-h"); if (hnd) return startHandleDrag(ev, hnd.dataset.h, strip, tOf);
      if (ev.target.closest(".cp-grip")) return startHandleDrag(ev, "ab", strip, tOf);
      S.hoverGs = null; startScrub(ev, strip, tOf);
    });
    strip.addEventListener("wheel", ev => { ev.preventDefault(); clipZoom(ev.deltaY > 0 ? 1.25 : 0.8, tOf(ev.clientX)); }, { passive: false });
    $("#cpEv").addEventListener("click", ev => { const m = ev.target.closest("[data-t]"); if (m) { seek(+m.dataset.t - 2); if (!S.playing) togglePlay(); } });
    $("#cpIn").onclick = () => clipKeySet("a"); $("#cpOut").onclick = () => clipKeySet("b");
    $("#cpPlay").onclick = () => { seek(CL.a); if (!S.playing) togglePlay(); };
    $("#cpZo").onclick = () => clipZoom(1.5); $("#cpZi").onclick = () => clipZoom(1 / 1.5);
    CL.built = true;
    requestAnimationFrame(() => clipStrip());
  }
  // everything that depends on the window: ticks, events, the filmstrip, then the range and the playhead
  function clipStrip() {
    const strip = $("#cpStrip"); if (!CL.on || !strip) return;
    const W = strip.clientWidth, H = strip.clientHeight; if (!W) return;
    CL.W = W;
    const w0 = CL.w0, w1 = CL.w1, span_ = w1 - w0, px = t => (t - w0) / span_ * W;
    // ruler: a step that leaves >= 70 px between labels
    const step = [1, 2, 5, 10, 15, 30, 60, 120, 300, 600].find(s => s / span_ * W >= 70) || 900;
    let rh = "";
    for (let t = Math.ceil(gsOf(w0) / step) * step; t <= gsOf(w1); t += step) {
      const x = px(t + OFF); rh += `<i class="cp-tick" style="left:${x.toFixed(1)}px"></i>${x > 18 && x < W - 18 ? `<span class="cp-tl" style="left:${x.toFixed(1)}px">${mmss(t)}</span>` : ""}`;
    }
    for (let t = Math.ceil(gsOf(w0) / (step / 5)) * (step / 5); t <= gsOf(w1); t += step / 5) if (Math.round(t / step * 1000) % 1000) rh += `<i class="cp-tick s" style="left:${px(t + OFF).toFixed(1)}px"></i>`;
    $("#cpRuler").innerHTML = rh;
    // events in the window (his kills, deaths, assists, knocks; objectives smaller), clickable
    const inW = e => e.t >= w0 && e.t <= w1;
    $("#cpEv").innerHTML = (G.events || []).filter(e => inW(e) && (["kill", "death", "assist", "knock", "knocked"].includes(e.kind) || e.kind === "objective")).map(e =>
      `<button class="cp-e ${e.kind}" data-t="${e.t}" style="left:${px(e.t).toFixed(1)}px" title="${esc(m_ss(e.game_s) + "  " + e.label)}">${ic(evKind(e), evColor(e), e.kind === "objective" || /knock|assist/.test(e.kind) ? 11 : 13)}</button>`).join("")
      + S.notes.filter(inW).map(n => `<button class="cp-e note" data-t="${n.t}" style="left:${px(n.t).toFixed(1)}px" title="${esc(m_ss(gsOf(n.t)) + "  " + n.text)}">${ic("note", COL.note, 10)}</button>`).join("");
    // filmstrip tiles
    const tw = Math.max(40, Math.round(H * 16 / 9)), n = Math.ceil(W / tw), film = $("#cpFilm"), dpr = Math.min(2, devicePixelRatio || 1);
    film.innerHTML = "";
    const jobs = [];
    for (let i = 0; i < n; i++) {
      const x = i * tw, t = w0 + Math.min(W, x + tw / 2) / W * span_, key = Math.round(t * 2) / 2;
      const c = h("canvas", "cp-tile"); c.width = Math.round(tw * dpr); c.height = Math.round(H * dpr); c.style.left = x + "px"; c.style.width = tw + "px"; c.dataset.k = key;
      film.appendChild(c);
      if (!fsDraw(c, key)) jobs.push({ key, t: key });
    }
    const mid = (CL.a + CL.b) / 2; jobs.sort((p, q) => Math.abs(p.t - mid) - Math.abs(q.t - mid));
    fsQueue(jobs);
    clipPaintRange(); clipReadouts(); clipHeadPaint(true);
  }
  function clipPaintRange() {
    if (!CL.on || !CL.W) return;
    const W = CL.W, px = t => (t - CL.w0) / (CL.w1 - CL.w0) * W, xa = Math.max(-2, Math.min(W + 2, px(CL.a))), xb = Math.max(-2, Math.min(W + 2, px(CL.b)));
    const box = $("#cpBox"); if (!box) return;
    box.style.transform = `translateX(${xa.toFixed(1)}px)`; box.style.width = Math.max(0, xb - xa).toFixed(1) + "px";
    $("#cpDimL").style.width = Math.max(0, xa).toFixed(1) + "px"; $("#cpDimR").style.left = xb.toFixed(1) + "px";
    $("#cpStrip .cp-h.in").style.transform = `translateX(${xa.toFixed(1)}px)`; $("#cpStrip .cp-h.out").style.transform = `translateX(${xb.toFixed(1)}px)`;
  }
  function clipHeadPaint(force) {
    const hd = $("#cpHead"); if (!hd || !CL.W) return;
    const x = Math.round((S.t - CL.w0) / (CL.w1 - CL.w0) * CL.W), out = x < -1 || x > CL.W + 1;
    if (x === CL.headPx && !force) return; CL.headPx = x;
    hd.style.transform = `translateX(${x}px)`; hd.style.visibility = out ? "hidden" : "";
  }
  // the numbers that follow the handles (both panels), written as text only
  function clipReadouts() {
    const set = (id, v) => { const e = document.getElementById(id); if (e && e.textContent !== v) e.textContent = v; };
    const len = clipLen(), lenTxt = len < 60 ? len.toFixed(1).replace(/\.0$/, "") + " s" : m_ss(len) + (len % 1 >= 0.05 ? "." + Math.floor((len % 1) * 10) : "");
    set("cpLen", lenTxt); set("cfLen", lenTxt);
    set("cpRange", `${tenths(gsOf(CL.a))} – ${tenths(gsOf(CL.b))}`);
    set("cpInT", tenths(gsOf(CL.a))); set("cpOutT", tenths(gsOf(CL.b)));
    set("cfRange", `${tenths(gsOf(CL.a))} – ${tenths(gsOf(CL.b))}`);
    set("cpHtA", tenths(gsOf(CL.a))); set("cpHtB", tenths(gsOf(CL.b)));
    const cap = $("#cfLenCap"); if (cap) cap.classList.toggle("max", len >= CLIP_MAX - 0.05);
  }

  /* ---- filmstrip: one hidden muted <video> on the same file seeks to each tile's time and draws it into a small canvas.
     Tiles are cached by half-second, nearest the clip first, one seek at a time; the strip works without them. ---- */
  const FS = { v: null, src: "", q: [], busy: false, cache: new Map(), gen: 0 };
  function fsVideo() {
    const src = asset(G.video && G.video.src);
    if (!src) return null;
    if (!FS.v) { FS.v = document.createElement("video"); FS.v.muted = true; FS.v.preload = "auto"; FS.v.playsInline = true; FS.v.crossOrigin = null; }
    if (FS.src !== src) { FS.src = src; FS.cache.clear(); FS.v.src = src; }
    return FS.v;
  }
  function fsDraw(c, key) {
    const img = FS.cache.get(FS.src + "|" + key); if (!img) return false;
    const x = c.getContext("2d"); x.drawImage(img, 0, 0, c.width, c.height); c.classList.add("ok"); return true;
  }
  function fsQueue(jobs) { FS.gen++; FS.q = jobs.map(j => ({ ...j, gen: FS.gen })); fsPump(); }
  function fsStop() { FS.q = []; FS.gen++; if (FS.v) { FS.v.removeAttribute("src"); try { FS.v.load(); } catch (e) { /* */ } FS.src = ""; } }
  const once = (el, name, ms) => new Promise(res => { let t = 0; const f = () => { clearTimeout(t); el.removeEventListener(name, f); res(true); }; el.addEventListener(name, f); t = setTimeout(() => { el.removeEventListener(name, f); res(false); }, ms); });
  async function fsPump() {
    if (FS.busy || !CL.on) return;
    const job = FS.q.shift(); if (!job) return;
    const v = fsVideo(); if (!v) return;
    FS.busy = true;
    try {
      if (v.readyState < 1 && !(await once(v, "loadedmetadata", 5000))) { FS.q = []; return; }
      const mt = job.t - clipStart();
      if (mt < 0 || mt > v.duration + 0.1) return;            // outside this file (demo clip): the tile stays empty
      v.currentTime = Math.min(Math.max(0, v.duration - 0.05), mt);
      if (!(await once(v, "seeked", 2500))) return;
      if (job.gen !== FS.gen && !document.querySelector(`#cpFilm canvas[data-k="${job.key}"]`)) return;
      const k = FS.src + "|" + job.key, H = 90, W = 160, c = document.createElement("canvas"); c.width = W; c.height = H;
      c.getContext("2d").drawImage(v, 0, 0, W, H);
      FS.cache.set(k, c); if (FS.cache.size > 240) FS.cache.delete(FS.cache.keys().next().value);
      document.querySelectorAll(`#cpFilm canvas[data-k="${job.key}"]`).forEach(t => fsDraw(t, job.key));
    } catch (e) { /* a frame that can't be drawn just stays empty */ }
    finally { FS.busy = false; if (CL.on && FS.q.length) setTimeout(fsPump, 0); }
  }

  /* ---- the right column: the clip's form (the tabs and notes step aside while clipping) ---- */
  function clipForm() {
    const F = $("#clipForm"); if (!F) return;
    const row = openRow(), from = G.fortnite ? "Fortnite" : G.statless ? esc(G.champion) : `${esc(G.champion)} vs ${esc(G.opponent)}`;
    F.innerHTML = `
      <div class="cf-head"><span class="cf-cap">${UIC.scissors(14)}New clip</span><span class="cf-from">from ${from}${row ? " · " + dayKey(row.date) : ""}</span>
        <button class="cf-x" type="button" title="Cancel (Esc)" aria-label="Cancel the clip">${ic("del", "currentColor", 12)}</button></div>
      <div class="cf-len"><span class="v mono" id="cfLen"></span><span class="r"><span class="mono" id="cfRange"></span><small id="cfLenCap">game time · up to 10 minutes</small></span></div>
      <label class="cf-lbl" for="cfTitle">Title</label>
      <input class="inp cf-title" id="cfTitle" maxlength="80" spellcheck="false" autocomplete="off" placeholder="What happened?">
      <div class="cf-file" id="cfFile" title="The file name your friends see in Discord"></div>
      <div class="cf-lbl">Sound</div>
      <div class="seg cf-audio" id="cfAudio" role="radiogroup" aria-label="Sound"></div>
      <div class="cf-why" id="cfAudioWhy"></div>
      <div class="cf-lbl">Size</div>
      <div class="cf-size" id="cfSize"><span class="v mono" id="cfSizeV">…</span><span class="cf-szw" id="cfSzW"></span></div>
      <div class="cf-in" id="cfIn"></div>
      <div class="cf-err" id="cfErr" role="alert" hidden></div>
      <div class="cf-foot">
        <button class="btn pri cf-save" id="cfSave" type="button"><span class="cf-st">Save clip</span><kbd>Enter</kbd><i class="cf-prog"></i></button>
        <button class="btn ghost" id="cfCancel" type="button">Cancel<kbd>Esc</kbd></button>
      </div>
      <div class="cf-keys"><kbd>C</kbd> clip mode <kbd>I</kbd> <kbd>O</kbd> in / out at the playhead <kbd>Space</kbd> plays the clip on a loop</div>`;
    const t = $("#cfTitle"); t.value = CL.title;
    t.oninput = () => { CL.title = t.value; CL.auto = !t.value.trim() ? true : false; clipFileLine(); };
    t.onkeydown = ev => {
      ev.stopPropagation();
      if (ev.key === "Enter") { ev.preventDefault(); clipSave(); }
      else if (ev.key === "Escape") { ev.preventDefault(); t.blur(); }
    };
    t.onblur = () => { if (!t.value.trim()) { CL.auto = true; CL.title = clipAutoTitle(); t.value = CL.title; clipFileLine(); } };
    const seg = $("#cfAudio");
    clipAudioOpts().forEach(o => {
      const b = h("button", "segb" + (String(o.v) === String(CL.audio) ? " on" : ""), esc(o.label)); b.type = "button"; b.setAttribute("role", "radio"); b.setAttribute("aria-checked", String(o.v) === String(CL.audio)); b.dataset.v = o.v;
      b.onclick = () => { CL.audio = o.v; seg.querySelectorAll(".segb").forEach(x => { const on = x === b; x.classList.toggle("on", on); x.setAttribute("aria-checked", on); }); $("#cfAudioWhy").textContent = o.why; clipEstimate(120); };
      seg.appendChild(b);
    });
    $("#cfAudioWhy").textContent = (clipAudioOpts().find(o => String(o.v) === String(CL.audio)) || {}).why || "";
    $("#cfSave").onclick = clipSave; $("#cfCancel").onclick = () => clipClose(); $(".cf-x", F).onclick = () => clipClose();
    clipReadouts(); clipFileLine(); clipSizePaint(); clipFormState(); clipInList();
    F.classList.remove("enter"); void F.offsetWidth; F.classList.add("enter");
  }
  // what the clip holds: his kills, deaths, assists, knocks and the objectives inside the range (click = see it)
  function clipInList() {
    const el = $("#cfIn"); if (!el) return;
    const evs = (G.events || []).filter(e => e.t >= CL.a && e.t <= CL.b && e.kind !== "building");
    const html = !evs.length ? "" : `<div class="cf-lbl">In this clip</div>` + evs.slice(0, 6).map(e =>
      `<button class="cf-ev" type="button" data-t="${e.t}"><span class="mono">${m_ss(e.game_s)}</span>${ic(evKind(e), evColor(e), 13)}<span class="tx">${evText(e)}</span></button>`).join("")
      + (evs.length > 6 ? `<div class="cf-more">and ${evs.length - 6} more</div>` : "");
    if (el._h === html) return; el._h = html; el.innerHTML = html;
    el.querySelectorAll("[data-t]").forEach(b => b.onclick = () => { seek(Math.max(CL.a, +b.dataset.t - 2)); if (!S.playing) togglePlay(); });
  }
  function clipFileLine() {
    const el = $("#cfFile"); if (!el) return;
    const [d, who, name] = clipFileName();
    el.innerHTML = `<span class="d">${esc(d ? d + " " + who : who)} </span><b>${esc(name)}</b><span class="d">.mp4</span>`;
  }
  function clipSizePaint() {
    const box = $("#cfSize"); if (!box) return;
    box.classList.remove("pending");
    const v = $("#cfSizeV"), w = $("#cfSzW");
    if (CL.est == null) { v.textContent = CL.estErr ? "–" : "…"; w.textContent = CL.estErr ? CL.estErr : ""; return; }
    v.textContent = "≈ " + fmtBytes(CL.est); w.textContent = CL.audio === "all" ? "all tracks" : "";
  }
  function clipFormState() {
    const F = $("#clipForm"); if (!F) return;
    F.classList.toggle("saving", CL.saving);
    const s = $("#cfSave"); if (s) { s.disabled = CL.saving; $(".cf-st", s).textContent = CL.saving ? "Saving…" : "Save clip"; }
    F.querySelectorAll("#cfTitle, #cfAudio .segb, #cfCancel").forEach(x => { x.disabled = CL.saving; });
    const e = $("#cfErr"); if (e) { e.hidden = !CL.err; e.textContent = CL.err; }
  }

  /* ---- "Clip this" on the timeline's events: a small card over the marker on hover or focus (right-click clips at once) ---- */
  const EP = { el: null, show: 0, hide: 0, mk: null };
  function evPop(mk, e) {
    clearTimeout(EP.hide); clearTimeout(EP.show);
    EP.show = setTimeout(() => {
      if (SCR || CL.on || !mk.isConnected) return;
      let el = EP.el; if (!el) { el = EP.el = h("div", "evpop"); el.setAttribute("role", "tooltip"); document.body.appendChild(el);
        el.addEventListener("pointerenter", () => clearTimeout(EP.hide)); el.addEventListener("pointerleave", () => evPopHide()); }
      EP.mk = mk;
      el.innerHTML = `<div class="ep-t"><span class="mono">${m_ss(e.game_s)}</span>${evText(e)}</div><button class="ep-clip" type="button">${UIC.scissors(13)}Clip this<span>15 s before · 5 s after</span></button>`;
      $(".ep-clip", el).onclick = () => clipEvent(e);
      const r = mk.getBoundingClientRect(); el.classList.add("on");
      const w = el.offsetWidth, x = Math.max(8, Math.min(innerWidth - w - 8, r.left + r.width / 2 - w / 2));
      const above = r.top - el.offsetHeight - 6 > 40;
      el.style.left = x + "px"; el.style.top = (above ? r.top - el.offsetHeight - 6 : r.bottom + 6) + "px"; el.classList.toggle("below", !above);
    }, 160);
  }
  function evPopHide(now) {
    clearTimeout(EP.show); clearTimeout(EP.hide);
    const go = () => { if (EP.el) EP.el.classList.remove("on"); EP.mk = null; };
    if (now) go(); else EP.hide = setTimeout(go, 220);
  }
  function evHook(m, e) {
    m.removeAttribute("title"); m.setAttribute("aria-label", `${m_ss(e.game_s)} ${e.label}`); m._ev = e;
    m.addEventListener("pointerenter", () => evPop(m, e)); m.addEventListener("pointerleave", () => evPopHide());
    m.addEventListener("focus", () => { if (viaKey) evPop(m, e); }); m.addEventListener("blur", () => evPopHide());
    m.addEventListener("pointerdown", () => evPopHide(true));
    m.addEventListener("contextmenu", ev => { ev.preventDefault(); ev.stopPropagation(); clipEvent(e); });
    m.addEventListener("keydown", ev => { if ((ev.key === "c" || ev.key === "C") && !ev.ctrlKey && !ev.altKey && !ev.metaKey) { ev.preventDefault(); ev.stopPropagation(); clipEvent(e); } });
    return m;
  }

  /* ================= CLIPS VIEW (from the library: Games | Clips) ================= */
  const THUMB = new Map();                  // clip name -> data URL of its first frame (this session)
  const TQ = { q: [], busy: 0 };
  function viewTabs(cur) {
    const n = CL.list ? CL.list.length : null;
    const d = h("div", "lv-vt"); d.setAttribute("role", "tablist"); d.setAttribute("aria-label", "Library");
    [["library", "Games", null], ["clips", "Clips", n]].forEach(([v, label, c]) => {
      const b = h("button", "vt" + (v === cur ? " on" : ""), `${label}${c != null ? `<span class="n">${c}</span>` : ""}`);
      b.type = "button"; b.setAttribute("role", "tab"); b.setAttribute("aria-selected", v === cur); b.onclick = () => { if (S.view !== v) setView(v); };
      d.appendChild(b);
    });
    return d;
  }
  async function clipsRefresh() { await clipsLoad(); if (S.view === "clips") clipsView(); else if (S.view === "library" && !S.libLoading) { const vt = $("#libview .lv-vt"); if (vt) vt.replaceWith(viewTabs("library")); } }
  const clipRowOf = c => lib.find(g => g.id === c.source) || null;
  const clipDay = c => { const d = new Date((c.created || 0) * 1000); return isFinite(d) ? `${["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][d.getDay()]} ${MON[d.getMonth()]} ${d.getDate()}` : ""; };
  const clipTimeOf = c => { const d = new Date((c.created || 0) * 1000); return isFinite(d) ? String(d.getHours()).padStart(2, "0") + ":" + String(d.getMinutes()).padStart(2, "0") : ""; };
  const clipIcon = (c, size) => {
    if (c.game === "fortnite") return fnIcon(size, "cc-gi");
    const r = clipRowOf(c);
    return r && r.championIcon ? IMG(r.championIcon, `class="cc-gi" width="${size}" height="${size}"`) : `<span class="cc-gi none" style="width:${size}px;height:${size}px">${gg("league", "#8C85A0", Math.round(size * .6))}</span>`;
  };
  function clipsView() {
    const V = $("#clipview"); V.innerHTML = ""; calm(V);
    $("#app").classList.remove("is-empty");
    const head = h("div", "lv-head cv-head");
    const left = h("div"); left.appendChild(viewTabs("clips"));
    const list = CL.list || [], total = list.reduce((a, c) => a + (+c.bytes || 0), 0);
    left.appendChild(h("div", "sub", CL.list == null ? (CL.listErr ? `Couldn't read the clips: ${esc(CL.listErr === "old" ? "this rift-review is older than clips" : CL.listErr)}` : "Loading your clips…")
      : list.length ? `${plural(list.length, "clip")} · ${fmtBytes(total)} · newest first · in the Clips folder of your recordings` : "Clips you save from your games land here"));
    head.appendChild(left);
    V.appendChild(head);
    if (CL.list == null) { clipsSide(); return; }
    if (!list.length) { V.appendChild(clipsEmpty()); clipsSide(); return; }
    if (!list.find(c => c.name === CL.sel)) CL.sel = list[0].name;
    let day = null, grid = null;
    list.forEach(c => {
      const dk = clipDay(c);
      if (dk !== day) { day = dk; V.appendChild(h("div", "lv-day", `<span>${esc(dk)}</span><span></span>`)); grid = h("div", "cv-grid"); V.appendChild(grid); }
      const th = THUMB.get(c.name) || (!REAL && c._thumb ? asset(c._thumb) : "");
      const card = h("div", "cc" + (c.name === CL.sel ? " sel" : "")); card.dataset.name = c.name;
      card.innerHTML = `<div class="cc-th">${th ? `<img src="${esc(th)}" alt="" class="ld">` : c.game === "fortnite" ? `<span class="cc-ph">${gg("fortnite", "#3A3450", 40)}</span>` : `<span class="cc-ph">${UIC.scissors(30)}</span>`}
          <span class="cc-play">${UIC.play}</span><span class="cc-len mono">${m_ss(c.seconds || 0)}</span></div>
        <div class="cc-t" title="${esc(c.title || c.name)}">${esc(c.title || c.name.replace(/\.mp4$/i, ""))}</div>
        <div class="cc-m">${clipIcon(c, 18)}<span class="w">${esc(c.game === "fortnite" ? "Fortnite" : c.champion || "League")}</span><span class="s">·</span><span>${clipTimeOf(c)}</span><span class="sz mono">${fmtBytes(c.bytes)}</span></div>`;
      card.onclick = () => clipSelect(c.name, true);
      kbRow(card, () => clipSelect(c.name, true));
      grid.appendChild(card);
      if (!th && REAL) thumbWant(c);
    });
    clipsSide();
  }
  function clipsEmpty() {
    const e = h("div", "empty cv-empty");
    const latest = lib.length ? lib[0] : null;
    e.innerHTML = `<div class="empty-mark cv-mark">${UIC.scissors(40)}</div>
      <h1>No clips yet</h1>
      <p>Clip a moment from any game you recorded: a kill, a steal, a throw your friends need to see. It saves as a small video file you paste straight into Discord.</p>
      <ol>
        <li><b>1</b><span>Open a game and find the moment. Clicking a kill or death on the timeline jumps to it.</span></li>
        <li><b>2</b><span>Press <kbd>C</kbd>, or right-click a kill and pick <i>Clip this</i>. Drag the gold handles to trim; <kbd>I</kbd> and <kbd>O</kbd> set them at the playhead.</span></li>
        <li><b>3</b><span>Name it and <span class="kw">Save</span>. Then <span class="kw">Copy</span> it and press <kbd>Ctrl</kbd> <kbd>V</kbd> in Discord.</span></li>
      </ol>
      ${latest ? `<button class="btn pri" id="cvLatest" type="button">${UIC.game}Open your latest game</button><span class="cv-latest">${isFn(latest) ? "Fortnite" : esc(latest.champion)} · ${dateShort(latest.date)}</span>` : ""}`;
    const b = $("#cvLatest", e); if (b) b.onclick = () => openGame(latest.id);
    return e;
  }
  function clipsSide() {
    const s = $("#clipside"); s.innerHTML = "";
    const c = (CL.list || []).find(x => x.name === CL.sel);
    if (!c) {
      s.appendChild(h("section", "ls-sec cs-none", `<h4>Clips</h4><p class="na">${CL.list && CL.list.length === 0 ? "Your clips show up here: play them, copy them for Discord, or open their folder." : ""}</p>`));
      return;
    }
    const row = clipRowOf(c);
    const sec = h("section", "ls-sec cs-sel");
    sec.innerHTML = `<h4>Selected clip <span>${esc(clipDay(c))} · ${clipTimeOf(c)}</span></h4>
      <div class="cs-player">${REAL ? `<video id="csVideo" controls preload="metadata" playsinline controlslist="nodownload noplaybackrate noremoteplayback" disablepictureinpicture src="${esc(clipSrc(c))}"></video>`
        : `<div class="cs-demo">${c._thumb ? `<img src="${esc(asset(c._thumb))}" alt="">` : ""}<span class="cc-play big">${UIC.play}</span></div>`}</div>
      <div class="cs-title">${esc(c.title || c.name)}</div>
      <div class="cs-meta">${clipIcon(c, 20)}<span>${esc(c.game === "fortnite" ? "Fortnite" : c.champion || "League")}</span><span class="s">·</span><span class="mono">${m_ss(c.seconds || 0)}</span><span class="s">·</span><span class="mono">${fmtBytes(c.bytes)}</span></div>
      <div class="cs-btns">
        <button class="btn pri" id="csCopy" type="button">${UIC.copy}Copy for Discord<kbd>Ctrl C</kbd></button>
        <button class="btn ghost" id="csReveal" type="button">${UIC.folder}Show in folder</button>
        <button class="btn ghost danger" id="csDel" type="button" title="Delete this clip (Del)">${UIC.trash}Delete</button>
      </div>
      <div class="cs-file mono" title="${esc(c.name)}">${esc(c.name)}</div>
      ${row ? `<button class="lnk cs-src" id="csSrc" type="button">Open the game it's from: ${isFn(row) ? "Fortnite" : esc(row.champion)}${row.opponent && laneGame(row) ? " vs " + esc(row.opponent) : ""}, ${dateShort(row.date)}</button>` : ""}`;
    s.appendChild(sec);
    $("#csCopy").onclick = () => clipCopy(c); $("#csReveal").onclick = () => clipReveal(c); $("#csDel").onclick = () => clipDelete(c);
    const src = $("#csSrc"); if (src) src.onclick = () => openGame(row.id);
    const v = $("#csVideo"); if (v) { v.volume = S.vol; v.addEventListener("error", () => { if (S.view === "clips") toast("This clip can't be played (the file is missing or still being written).", true); }); }
  }
  function clipSelect(name, play) {
    const same = CL.sel === name; CL.sel = name;
    document.querySelectorAll("#clipview .cc").forEach(x => x.classList.toggle("sel", x.dataset.name === name));
    if (!same) clipsSide();
    const v = $("#csVideo"); if (v && play) { if (same && !v.paused) v.pause(); else v.play().catch(() => {}); }
    const el = [...document.querySelectorAll("#clipview .cc")].find(x => x.dataset.name === name); if (el) { el.scrollIntoView({ block: "nearest" }); if (viaKey) el.focus({ preventScroll: true }); }
  }
  function clipDelete(c) {
    const old = $(".gmodal"); if (old) old.remove();
    const m = h("div", "gmodal", `<div class="gbox" role="alertdialog" aria-label="Delete this clip?"><h3>Delete this clip?</h3>
      <p><b style="color:var(--tx)">${esc(c.title || c.name)}</b> · ${m_ss(c.seconds || 0)} · ${fmtBytes(c.bytes)}<br>The video file and its details are removed from the Clips folder. This can't be undone. The game it came from stays.</p>
      <div class="gbtns"><button class="btn pri danger" type="button" id="cdYes">${UIC.trash}Delete clip</button><button class="btn ghost" type="button" id="cdNo">Cancel</button></div></div>`);
    const close = () => { m.remove(); removeEventListener("keydown", esck, true); const d = $("#csDel"); if (d) d.focus({ preventScroll: true }); };
    const esck = ev => { if (ev.key === "Escape") { ev.preventDefault(); ev.stopImmediatePropagation(); close(); } };
    addEventListener("keydown", esck, true);
    m.addEventListener("pointerdown", ev => { if (ev.target === m) close(); });
    document.body.appendChild(m);
    $("#cdNo").onclick = close;
    $("#cdYes").onclick = async () => {
      $("#cdYes").disabled = true;
      const pv = $("#csVideo"); if (pv) { pv.pause(); pv.removeAttribute("src"); pv.load(); } // let go of the file first (exFAT/FAT locks open files)
      try { await clipApi.del(c.name); }
      catch (e) { if (e.status !== 404) { close(); toast("Couldn't delete the clip: " + netMsg(e), true); return; } }
      m.remove(); removeEventListener("keydown", esck, true);
      const L = CL.list || [], i = L.findIndex(x => x.name === c.name);
      CL.list = L.filter(x => x.name !== c.name); THUMB.delete(c.name);
      CL.sel = CL.list.length ? CL.list[Math.min(i, CL.list.length - 1)].name : null;
      clipsView(); toast("Clip deleted");
      const nx = $("#clipview .cc.sel"); if (nx) nx.focus({ preventScroll: true });
    };
    $("#cdNo").focus();
  }
  // first frames for the grid: up to 2 hidden <video>s at a time (the side player keeps a connection free) (Chromium caps live media players), each drawn into a JPEG
  // once and dropped
  function thumbWant(c) { if (!TQ.q.some(x => x.name === c.name)) TQ.q.push(c); thumbPump(); }
  function thumbPump() {
    while (TQ.busy < 2 && TQ.q.length) thumbOne(TQ.q.shift());
  }
  async function thumbOne(c) {
    TQ.busy++;
    const v = document.createElement("video"); v.muted = true; v.preload = "metadata"; v.playsInline = true;
    try {
      v.src = clipSrc(c);
      if (await once(v, "loadedmetadata", 6000)) {
        v.currentTime = Math.min(0.05, (v.duration || 1) / 2);
        if (await once(v, "seeked", 4000)) {
          const cv = document.createElement("canvas"); cv.width = 384; cv.height = 216;
          cv.getContext("2d").drawImage(v, 0, 0, cv.width, cv.height);
          const url = cv.toDataURL("image/jpeg", 0.82); THUMB.set(c.name, url);
          const card = [...document.querySelectorAll("#clipview .cc")].find(x => x.dataset.name === c.name);
          if (card) { const th = $(".cc-th", card), ph = $(".cc-ph", th); if (ph) ph.outerHTML = `<img src="${url}" alt="">`; }
        }
      }
    } catch (e) { /* no picture: the card keeps its placeholder */ }
    finally { v.removeAttribute("src"); try { v.load(); } catch (e) { /* */ } TQ.busy--; thumbPump(); }
  }
  // clips view keys: arrows move, Enter / Space play, Delete asks, Ctrl+C copies, Esc goes back to the games
  function clipsKey(ev) {
    const k = ev.key, tg = ev.target;
    if (/^(INPUT|TEXTAREA|SELECT)$/.test(tg.tagName) || $(".gmodal")) return false;
    const L = CL.list || []; if (!L.length) return false;
    const c = L.find(x => x.name === CL.sel);
    if ((ev.ctrlKey || ev.metaKey) && (k === "c" || k === "C")) { if (c) { ev.preventDefault(); clipCopy(c); } return true; }
    if (ev.ctrlKey || ev.altKey || ev.metaKey) return false;
    if (k === "Delete") { if (c) { ev.preventDefault(); clipDelete(c); } return true; }
    if ((k === "Enter" || k === " ") && !(tg.closest && tg.closest("button, video"))) { ev.preventDefault(); if (c) clipSelect(c.name, true); return true; }
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(k) || (tg.tagName === "VIDEO")) return false;
    ev.preventDefault();
    const cards = [...document.querySelectorAll("#clipview .cc")], i = Math.max(0, cards.findIndex(x => x.dataset.name === CL.sel));
    const cols = (() => { const g = cards[i] && cards[i].parentElement; return g ? Math.max(1, getComputedStyle(g).gridTemplateColumns.split(" ").length) : 1; })();
    const j = k === "Home" ? 0 : k === "End" ? cards.length - 1 : Math.max(0, Math.min(cards.length - 1, i + ({ ArrowLeft: -1, ArrowRight: 1, ArrowUp: -cols, ArrowDown: cols })[k]));
    if (cards[j]) clipSelect(cards[j].dataset.name, false);
    return true;
  }

  /* ================= VIEW SWITCH + KEYS ================= */
    function setView(v) {
    if (S.view === "settings" && v !== "settings") settingsFlush();   // settings save by themselves; leaving writes any pending edit
    viewNow(v);
  }
  function viewNow(v) {
    if (v !== "review") { clipClose(); evPopHide(true); }
    if (v !== "clips") { const cv = $("#csVideo"); if (cv) cv.pause(); }
    S.view = v;
    const app = $("#app"); app.classList.toggle("is-review", v === "review"); app.classList.toggle("is-library", v === "library"); app.classList.toggle("is-settings", v === "settings"); app.classList.toggle("is-clips", v === "clips");
    app.classList.remove("is-empty");      // set by the library's loading state; a deep link opens review straight from it
    if (v !== "review" && S.playing) { savePos(); VID().pause(); S.playing = false; }
    if (v !== "review" && S.fs) { if (document.fullscreenElement) document.exitFullscreen().catch(() => {}); setFs(false); }
    // not while the library is still loading: that erased a #review/<id> deep link before it was read (break-it #2)
    if (REAL && !S.libLoading) history.replaceState(null, "", v === "review" && G ? "#review/" + enc(G.id) : v === "settings" ? "#settings" : v === "clips" ? "#clips" : "#library");
    titlebar();
    if (v === "review") { rail(); transport(); seekbar(); gameHead(); tabs(); tabBody(); timeline(); notes(); setPoster(); lastMin = G.statless ? null : cursorMin(); }
    else if (v === "settings") settingsOpen();
    else if (v === "clips") {
      clipsView();
      const was = JSON.stringify((CL.list || []).map(c => c.name));
      clipsLoad().then(() => { if (S.view === "clips" && JSON.stringify((CL.list || []).map(c => c.name)) !== was) clipsView(); });
    }
    else { app.classList.remove("is-empty"); libview(); }
  }
  async function openGame(id, t) {
    if (!REAL) { clipClose(); S.selId = id; if (t != null) S.t = t; setView("review"); seek(S.t); return; }
    S.selId = id;
    let g;
    try { g = await getVM(id); }
    catch (e) { toast("Couldn't open this game: " + e.message, true); return; }
    const switching = S.openId !== id;     // the game in the player (G may only be bound for the library's glance)
    if (switching) clipClose();
    if (switching && S.view === "review") savePos();
    bindGame(g);
    if (!g._tracks) { g.audioTracks = await getTracks(id); g._tracks = true; }
    if (switching) { S.audio = defaultAudioSet(g); S.speed = CFG.defaultSpeed; }   // review settings: default audio + speed per game
    const saved = switching ? loadPos(id) : null;
    S.t = t != null ? t : switching ? (saved != null ? saved : Math.max(0, OFF)) : S.t;
    S.openId = id;
    setVideo();
    setView("review");
    seek(S.t);
  }
  document.addEventListener("keydown", ev => {
    if (ev.ctrlKey && !ev.altKey && !ev.metaKey && ev.key === ",") { ev.preventDefault(); toggleSettings(); return; }
    if (ev.key === "Escape" && S.view === "settings") { ev.preventDefault(); if ($(".gmodal")) $(".gmodal").remove(); else toggleSettings(true); return; }
    const tg = ev.target;
    if (S.view === "library" && !ev.ctrlKey && !ev.altKey && !ev.metaKey && !$(".gmodal") && libKey(ev)) return;
    if (S.view === "clips") { if (clipsKey(ev)) return; if (ev.key === "Escape" && !$(".gmodal")) { setView("library"); return; } }
    if (SCR && ev.key !== "Escape") return;                  // no playback keys in the middle of a drag (use2 #4)
    // A7: Enter on a focused button, select or row presses that control. Space does too outside the review view; in the review
    // view Space is always play / pause, whatever was clicked last (Jason 2026-12-06). preventDefault below also stops the
    // focused button's own Space click.
    if ((ev.key === "Enter" || (ev.key === " " && S.view !== "review")) && tg.closest && tg.closest("button, select, [role=button], [role=switch]")) return;
    if (S.view !== "review" || tg.tagName === "INPUT" || tg.tagName === "TEXTAREA" || tg.isContentEditable || ev.ctrlKey || ev.altKey || ev.metaKey) return;
    const k = ev.key;
    // clip mode (2026-12-09): Esc cancels, Enter saves, I / O set the ends at the playhead (Shift = go to that end); notes wait
    if (CL.on) {
      if (k === "Escape") { ev.preventDefault(); clipClose(); return; }
      if (k === "Enter") { ev.preventDefault(); clipSave(); return; }
      if (k === "i" || k === "I") { ev.preventDefault(); if (ev.shiftKey) seek(CL.a); else clipKeySet("a"); return; }
      if (k === "o" || k === "O") { ev.preventDefault(); if (ev.shiftKey) seek(CL.b); else clipKeySet("b"); return; }
      if (k === "n" || k === "N") { ev.preventDefault(); toast("Finish the clip first: Enter saves it, Esc cancels it"); return; }
    }
    if (k === "c" || k === "C") { ev.preventDefault(); if (CL.on) clipClose(); else clipFromKey(); return; }
    // Regimen parity (fix wave 1b): K play/pause, M mute, [ ] or < > speed, D / Shift+D next / previous death, Backspace = back to before the last jump
    const SP = [0.25, 0.5, 1, 1.5, 2];
    const speed = d => { const i = Math.max(0, SP.indexOf(S.speed)); S.speed = SP[Math.max(0, Math.min(SP.length - 1, i + d))]; VID().playbackRate = S.speed; Object.values(AUD).forEach(a => { a.playbackRate = S.speed; }); transport(); };
    const deaths = () => ((G && G.events) || []).filter(e => e.kind === "death").map(e => e.t);
    if (k === " " || k === "k" || k === "K") { ev.preventDefault(); togglePlay(); }
    else if (k === "m" || k === "M") { S.muted = !S.muted; applyVolume(); transport(); }
    else if (k === "[" || k === "<") speed(-1);
    else if (k === "]" || k === ">") speed(1);
    else if (k === "d" || k === "D") {
      const ds = deaths(), L = leadOf("death"); let t;
      if (ev.shiftKey) {                                       // previous death: the one before the death whose lead-in we are in (use2 #3)
        let i = ds.reduce((a, x, j) => x - L <= S.t + 1 ? j : a, -1);
        if (i >= 0 && S.t <= ds[i] + 3) i--;
        t = ds[i];
      } else t = ds.find(x => x - L > S.t + 0.5);
      if (t != null) jump(t, L);
    }
    else if (k === "Backspace") { if (S.backT != null) { const b = S.backT; S.backT = null; seek(b); } }
    else if (k === "ArrowLeft") seekKey(S.t - 5);
    else if (k === "ArrowRight") seekKey(S.t + 5);
    else if (k === ",") seekKey(S.t - 1 / 60);
    else if (k === ".") seekKey(S.t + 1 / 60);
    else if (k === "n" || k === "N") { ev.preventDefault(); startNote(); }
    else if (k === "f" || k === "F") fullscreen();
    else if (k === "t" || k === "T") toggleTimeline();
    else if (k === "Escape") { if (PL().classList.contains("pseudo")) setFs(false); else if (!SCR && !S.fs && !document.fullscreenElement && !$(".nrow.edit")) setView("library"); }   // B23
  });
  // click the picture = play/pause, double-click = full screen (Regimen parity); a short delay so a double-click doesn't also toggle play
  { let ct = null; const v = document.getElementById("video");
    if (v) { v.addEventListener("click", () => { clearTimeout(ct); ct = setTimeout(togglePlay, 220); });
             v.addEventListener("dblclick", () => { clearTimeout(ct); fullscreen(); }); } }
  window.addEventListener("resize", () => { const cv = $("#curve"); if (cv && S.view === "review" && timelineShown()) drawCurve(cv); if (G && S.view === "review") updateCursor(); });

  /* ================= START ================= */
  function loadScript(src) { return new Promise((res, rej) => { const s = document.createElement("script"); s.src = src; s.onload = res; s.onerror = () => rej(new Error("can't load " + src)); document.head.appendChild(s); }); }
  async function initDemo() {
    await loadScript("../demo/data/demo.js");
    D = window.DEMO;
    // ?fx=<match id>: one of Jason's real 2026-12-02 games (fixtures/raw/wave3) in place of the demo game, so the timeline is
    // judged on real numbers (ARAM, flex, a lost game); the picture stays the demo poster. &t=<video s>, &gold=team|you.
    const fx = params.get("fx");
    if (fx && /^[A-Z0-9]+_\d+$/.test(fx)) {
      await loadScript("../../fixtures/raw/wave3/" + fx + ".js");
      const r = window.RR_FX[fx], g = RiftModel.buildGame(r, await RiftModel.dd(r.game.gameVersion));
      g.video = D.game.video; g.audioTracks = D.game.audioTracks;
      g.notes = [{ t: 300, text: "MOCK: walked into river with no vision" }, { t: 700, text: "MOCK: good gank, waited for the flash" }, { t: 712, text: "MOCK: second note close by" }, { t: 1100, text: "MOCK: should have based with 1900 gold" }].map(n => ({ ...n, t: n.t + (g.offset || 0) }));
      D.game = g; D.game.matchId = fx;
    }
    if (params.get("gold")) S.goldView = params.get("gold");
    D.game.id = D.game.matchId;
    lib = ST.empty ? [] : D.library.map(g => ({ ...g, id: g.matchId, hasStats: true }));
    // Fortnite demo rows (the same MOCK sidecars as devserver.py): one with kills from the replay, one with deaths only
    const FNE = ST.fn ? demoFortnite() : [];
    if (FNE.length) { lib = lib.concat(FNE.map(e => RiftModel.libRow(e, RiftModel.makeDD(null)))); lib.sort((a, b) => b.date.localeCompare(a.date)); }
    if (ST.keep) lib[ST.sel].kept = true;
    S.selId = lib.length ? (ST.game === "fortnite" ? lib.find(isFn) : lib[ST.sel || 0]).id : null;
    await settingsLoad();
    await clipsLoad();
    Object.entries(ST.set || {}).forEach(([k, v]) => { setp(SET.saved, k, v); setp(SET.work, k, v); });
    recWatch();
    if (ST.open === "fn") {
      const e = FNE[0], g = RiftModel.fortniteGame({ library: e, notes: [{ id: "fn1", t: 198, text: "MOCK: dropped too late, the other squad had the chest" }, { id: "fn2", t: 905, text: "MOCK: should have built before peeking" }] });
      // no Fortnite footage in the demo: a plain placeholder picture, so a League frame never stands in for it
      g.video = { src: "", clipStartS: 0, posters: { 0: "data:image/svg+xml," + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 900"><rect width="1600" height="900" fill="#0b0a10"/><g transform="translate(740 330) scale(7.5)" opacity=".5">${GG.fortnite("#3A2D62")}</g><text x="800" y="560" fill="#5E5870" font-family="sans-serif" font-size="30" text-anchor="middle">demo: no Fortnite footage in the mock data</text></svg>`) } };
      g.audioTracks = D.game.audioTracks.map(t => ({ id: t.id, name: t.name }));
      D.game = g; S.openId = g.id; S.selId = g.id; bindGame(g);
      S.t = params.get("t") ? +params.get("t") : 205;
    } else { bindGame(D.game); S.openId = D.game.id; S.t = params.get("t") ? +params.get("t") : fx ? 1351 + (D.game.offset || 0) : 1080; }   // 17:59 game time (Rengar kills Amumu)
    setVideo();
    setView(S.view);
    if (ST.fs && S.view === "review") setFs(true, true);   // shots: the full-screen layout without the browser's full screen
    if (ST.clip && S.view === "review") {
      if (ST.clip === "key") clipOpen(S.t - 20, S.t + 10, false);
      else { const ks = G.events.filter(e => e.kind === "kill"), e = ks.reduce((b, x) => !b || Math.abs(x.t - S.t) < Math.abs(b.t - S.t) ? x : b, null); if (e) clipEvent(e); }
      if (ST.save) await clipSave();
    }
    if (ST.pop && S.view === "review") { const m = [...document.querySelectorAll("#timeline .mk.em.kill")].reduce((b, x) => !b || Math.abs(x._ev.t - S.t) < Math.abs(b._ev.t - S.t) ? x : b, null); if (m) { evPop(m, m._ev); await new Promise(r => setTimeout(r, 400)); } }
    if (ST.del && CL.list && CL.list.length) { CL.sel = CL.list[0].name; clipsView(); clipDelete(CL.list[0]); }
    if (ST.menu) recOpen(false);
    updWatch();
    if (ST.whatsnew) whatsNew();
    if (ST.fbOpen) { Object.assign(FB, ST.fbOpen); fbOpen(); if (FB.peek) await fbDiagLoad(); if (ST.fb) await fbSend(); }
  }
  function demoFortnite() {
    const mk = (when, dur, marks, events) => ({ id: when + " Fortnite", matchId: null, path: "Fortnite/" + when + " Fortnite.mp4", folder: "Fortnite", kept: false, game: "fortnite",
      sidecar: { match_id: "", champion: "Fortnite", recorded: when, duration_s: dur, loading_trimmed: false, queue: 0, game: "fortnite", original: when + " Fortnite.mp4",
        marks: marks.map(t => ({ t, game_s: t })), events: events.map(([t, kind, weapon, credited]) => Object.assign({ t, kind }, weapon ? { weapon } : {}, credited != null ? { credited } : {})).sort((a, b) => a.t - b.t) } });
    const a = mk("2026-11-26 22-40", 1412, [300.5], [[212.0, "knock", "Striker Pump Shotgun"], [213.4, "kill", "Striker Pump Shotgun", true], [655.8, "knock", "Hammer Assault Rifle", true],
        [660.2, "kill", "Hammer Assault Rifle", false], [902.1, "knocked"], [1101.0, "kill", "Hammer Assault Rifle", true], [1150.6, "kill", null, false], [1388.2, "death"]]);
    a.sidecar.fortnite = { elims: 3, placement: 4 };          // the game's own numbers (replay); the second match has no replay data
    return [a, mk("2026-11-25 19-05", 645, [], [[212.4, "death"], [598.0, "death"]])];
  }
  async function loadNoteCounts() {
    const todo = lib.filter(g => g.notes == null), work = async () => {
      while (todo.length) { const g = todo.shift(); try { g.notes = (await API.get("notes/" + enc(g.id)) || []).length; } catch (e) { g.notes = 0; } }
    };
    await Promise.all([work(), work(), work(), work()]);
    if (S.view === "library") libview(); else if (S.view === "review") rail();
  }
  async function initReal() {
    const m = location.hash.match(/^#review\/(.+)$/), want = m && decodeURIComponent(m[1]);   // read before any setView
    S.libLoading = true; S.libError = null; S.recorder = "unknown";
    setView(S.view === "review" && G ? "review" : "library");
    recWatch();                                                  // the title-bar light: GET /api/recorder (recorder menu)
    updWatch();                                                  // the green update arrow: GET /api/update
    if (!S.version) API.get("status").then(st => { S.version = (st && st.version) || ""; }).catch(() => {});
    try {
      const [L, d] = await Promise.all([API.get("library"), RiftModel.dd(null), settingsLoad(true)]);
      DDL = d;
      lib = (L.games || []).map(e => RiftModel.libRow(e, d));
      S.libLoading = false;
      // a remembered queue tab that has no games any more (and isn't one of the three always shown) falls back to All
      S.mode = modeInfo(S.mode).key;
      if (S.mode !== "all" && !modeInfo(S.mode).core && !lib.some(g => modeOf(g) === S.mode)) S.mode = "all";
    } catch (e) { S.libLoading = false; S.libError = e.message; setView("library"); return; }
    S.selId = S.selId && lib.find(g => g.id === S.selId) ? S.selId : lib.length ? lib[0].id : null;
    if (want && lib.find(g => g.id === want)) await openGame(want);
    else if (location.hash === "#settings") { SET.prev = "library"; setView("settings"); }   // A21: the hash is read too
    else if (location.hash === "#clips") setView("clips");
    else if (CFG.openOn === "lastGame" && lib.length) await openGame(lib[0].id);   // review setting: open on the newest game
    else setView("library");
    loadNoteCounts();
    if (CL.list == null) clipsRefresh();          // the count on the library's Clips tab
  }
  // A21: #library / #settings / #review/<id> typed or pasted into the address work like the buttons (real mode; replaceState never fires this)
  addEventListener("hashchange", () => {
    if (!REAL || S.libLoading || S.libError) return;
    const hsh = location.hash;
    if (hsh === "#settings") { if (S.view !== "settings") { SET.prev = S.view; setView("settings"); } }
    else if (hsh === "#library") { if (S.view !== "library") setView("library"); }
    else if (hsh === "#clips") { if (S.view !== "clips") setView("clips"); }
    else { const m = hsh.match(/^#review\/(.+)$/); if (m && lib.find(g => g.id === decodeURIComponent(m[1])) && !(S.view === "review" && S.openId === decodeURIComponent(m[1]))) openGame(decodeURIComponent(m[1])); }
  });
  titlebarInit();
  recInit();
  fbInit();
  videoInit();
  seekInit();
  syncMax();
  // Reveal (2026-12-01, after Jason: "it just opens suddenly, it doesn't feel clean"; Warcraft Recorder only shows its
  // window on ready-to-show): the exe creates the window hidden; once the first view is drawn, the fonts are in and the
  // visible pictures have loaded (at most ~0.7 s of waiting), the page fades in and asks the exe to show the window.
  // The exe shows it anyway after 3 s, so a failure here can never leave it invisible.
  async function reveal() {
    const imgs = [...document.querySelectorAll("img")].filter(i => !i.complete && !/^https?:/.test(i.getAttribute("src") || "") && i.getBoundingClientRect().top < innerHeight);
    const loaded = Promise.all(imgs.map(i => new Promise(r => { i.addEventListener("load", r, { once: true }); i.addEventListener("error", r, { once: true }); })));
    await Promise.race([Promise.all([document.fonts.ready, loaded]), new Promise(r => setTimeout(r, 300))]);
    await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));   // two frames: the page is painted
    document.body.classList.add("shown");
    windowAction("show");
  }
  // pictures fade in when they arrive instead of popping (thumbnails, champion icons)
  document.addEventListener("load", ev => { if (ev.target.tagName === "IMG") { ev.target.classList.add("ld"); SEEN_IMG.add(ev.target.getAttribute("src")); } }, true);
  (REAL ? initReal() : initDemo()).catch(e => { console.error(e); toast("Start failed: " + e.message, true); }).finally(reveal);
})();
