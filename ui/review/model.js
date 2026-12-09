/* rift-recorder review: the view model, built in the page from the raw League-client JSON the review exe serves
   (a line-for-line port of ui/demo/build_demo_data.py; contract: ui/API.md), plus Data Dragon names and icons cached
   in localStorage. Pure functions: also loads in node (module.exports) so the port can be checked against demo.js. */
(function (root) {
  "use strict";
  const CDN = "https://ddragon.leagueoflegends.com";

  /* ---------- queues ---------- */
  const QUEUES = {
    420: ["Ranked Solo/Duo", "Ranked Solo"], 440: ["Ranked Flex", "Ranked Flex"], 400: ["Normal Draft", "Normal"], 430: ["Normal Blind", "Normal"],
    490: ["Quickplay", "Quickplay"], 480: ["Swiftplay", "Swiftplay"], 450: ["ARAM", "ARAM"], 1700: ["Arena", "Arena"], 1710: ["Arena", "Arena"], 2400: ["ARAM Mayhem", "ARAM Mayhem"],
    1900: ["URF", "URF"], 900: ["ARURF", "ARURF"], 1020: ["One for All", "OFA"], 3140: ["Practice Tool", "Practice"], 0: ["Custom", "Custom"],
    830: ["Co-op vs AI", "Co-op"], 840: ["Co-op vs AI", "Co-op"], 850: ["Co-op vs AI", "Co-op"], 870: ["Co-op vs AI", "Co-op"],
    880: ["Co-op vs AI", "Co-op"], 890: ["Co-op vs AI", "Co-op"],
  };
  // games whose numbers mean something next to each other: Summoner's Rift ranked + normal (not ARAM, Arena, Practice Tool, customs)
  const RIFT_QUEUES = new Set([420, 440, 400, 430, 480, 490]);
  const countsForStats = row => !!(row && row.kda && RIFT_QUEUES.has(row.queueId));
  const queueName = (q, short) => (QUEUES[q] || ["Queue " + q, "Queue " + q])[short ? 1 : 0];

  /* ---------- modes: the library's queue tabs (wave 3, Jason 2026-12-03: "ARAM mixed in with flex mixed in with solo
     queue ... look at some websites"). dpm.lol / tracker.gg / u.gg split Solo, Flex, ARAM, Arena and the rest; a game
     whose queue nobody knows (no cached match, no queue in its sidecar) gets its own bucket, never a ranked one. ---------- */
  const MODES = [
    { key: "all", tab: "All" },
    { key: "solo", tab: "Ranked Solo/Duo", core: true },
    { key: "flex", tab: "Ranked Flex", core: true },
    { key: "aram", tab: "ARAM", core: true },
    { key: "normal", tab: "Normal" },                 // draft, blind, quickplay, swiftplay
    { key: "arena", tab: "Arena" },
    { key: "other", tab: "Other modes" },             // URF, One for All, co-op vs AI, clash, rotating modes
    { key: "practice", tab: "Practice & custom" },
    { key: "unknown", tab: "Unknown queue" },
  ];
  const MODE_OF_QUEUE = { 420: "solo", 440: "flex", 400: "normal", 430: "normal", 480: "normal", 490: "normal",
    450: "aram", 2400: "aram", 100: "aram", 720: "aram", 1700: "arena", 1710: "arena", 3140: "practice", 0: "practice" };
  // demo rows carry only the short queue name
  const MODE_OF_SHORT = { "Ranked": "solo", "Ranked Solo": "solo", "Flex": "flex", "Ranked Flex": "flex", "Normal": "normal", "Quickplay": "normal",
    "Swiftplay": "normal", "ARAM": "aram", "ARAM Mayhem": "aram", "Arena": "arena", "Practice": "practice", "Custom": "practice" };
  function modeOf(row) {
    if (row && row.game === "fortnite") return "fortnite";     // not a League queue: never in a queue tab's numbers
    const q = row ? row.queueId : null;
    if (q != null && q !== "" && isFinite(q)) return MODE_OF_QUEUE[+q] || "other";
    return (row && MODE_OF_SHORT[row.queue]) || "unknown";
  }

  /* ---------- small helpers ---------- */
  const r1 = x => Math.round(x * 10) / 10;
  const r2 = x => Math.round(x * 100) / 100;
  const title = s => String(s || "").toLowerCase().replace(/(^|[^a-z])([a-z])/g, (m, a, b) => a + b.toUpperCase());
  const pad = n => String(n).padStart(2, "0");
  const localDate = ms => { const d = new Date(ms); return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`; };
  const norm = s => String(s || "").toLowerCase().replace(/[^a-z]/g, "");

  /* ---------- Data Dragon (https, cached in localStorage) ---------- */
  const store = (() => { try { return root.localStorage || null; } catch (e) { return null; } })();
  const lsGet = k => { try { return store ? JSON.parse(store.getItem(k)) : null; } catch (e) { return null; } };
  const lsSet = (k, v) => { try { store && store.setItem(k, JSON.stringify(v)); } catch (e) { /* quota: run without cache */ } };
  const getJSON = async url => { const r = await fetch(url); if (!r.ok) throw new Error(url + " → " + r.status); return r.json(); };
  let versionsP = null;
  function versions() {
    return versionsP || (versionsP = (async () => {
      const c = lsGet("rr.dd.versions");
      if (c && Date.now() - c.at < 12 * 3600e3) return c.list;
      try { const list = (await getJSON(CDN + "/api/versions.json")).filter(v => /^\d+\.\d+\.\d+$/.test(v)).slice(0, 80); lsSet("rr.dd.versions", { at: Date.now(), list }); return list; }
      catch (e) { return c ? c.list : []; }
    })());
  }
  const mm = v => String(v || "").split(".").slice(0, 2).join(".");
  function pickVersion(list, gameVersion) { return (gameVersion && list.find(v => mm(v) === mm(gameVersion))) || list[0] || null; }

  function makeDD(v, data) {
    data = data || { champ: {}, spell: {}, rune: {} };
    const byName = {};
    Object.entries(data.champ).forEach(([k, [id, name]]) => { byName[norm(name)] = +k; byName[norm(id)] = +k; });
    const base = v ? `${CDN}/cdn/${v}/img` : null;
    return {
      version: v, ok: !!(v && Object.keys(data.champ).length),
      champName: cid => (data.champ[cid] || [null, cid ? "Champion " + cid : "Unknown"])[1],
      champIcon: cid => base && data.champ[cid] ? `${base}/champion/${data.champ[cid][0]}.png` : "",
      champSplash: cid => data.champ[cid] ? `${CDN}/cdn/img/champion/splash/${data.champ[cid][0]}_0.jpg` : "",
      champByName: name => byName[norm(name)] || null,
      itemIcon: iid => iid && base ? `${base}/item/${iid}.png` : null,
      spellIcon: sid => base && data.spell[sid] ? `${base}/spell/${data.spell[sid][0]}.png` : null,
      rune: rid => data.rune[rid] ? { name: data.rune[rid][0], icon: `${CDN}/cdn/img/${data.rune[rid][1]}` } : null,
    };
  }
  const DDS = {};
  /** Data Dragon for a game version (newest version whose major.minor matches, else newest). Never throws. */
  function dd(gameVersion) {
    return (async () => {
      const list = await versions(), v = pickVersion(list, gameVersion);
      if (!v) return fallbackDD();
      return DDS[v] || (DDS[v] = (async () => {
        let data = lsGet("rr.dd." + v);
        if (!data) {
          try {
            const [ch, sp, ru] = await Promise.all(["champion.json", "summoner.json", "runesReforged.json"].map(f =>
              getJSON(`${CDN}/cdn/${v}/data/en_US/${f}`)));
            data = { champ: {}, spell: {}, rune: {} };
            Object.values(ch.data).forEach(c => { data.champ[c.key] = [c.id, c.name]; });
            Object.values(sp.data).forEach(s => { data.spell[s.key] = [s.id, s.name]; });
            ru.forEach(t => { data.rune[t.id] = [t.name, t.icon]; t.slots.forEach(sl => sl.runes.forEach(r => { data.rune[r.id] = [r.name, r.icon]; })); });
            lsSet("rr.dd." + v, data);
            const keep = lsGet("rr.dd.cached") || []; keep.unshift(v);
            const uniq = [...new Set(keep)]; uniq.slice(3).forEach(old => { try { store && store.removeItem("rr.dd." + old); } catch (e) {} });
            lsSet("rr.dd.cached", uniq.slice(0, 3));
          } catch (e) { return fallbackDD(); }
        }
        return makeDD(v, data);
      })());
    })();
  }
  function fallbackDD() {                    // offline: any cached version beats nothing
    const v = (lsGet("rr.dd.cached") || [])[0];
    return makeDD(v || null, v ? lsGet("rr.dd." + v) : null);
  }

  /* ---------- the video offset rule (API.md) ---------- */
  function videoOffset(sc) {
    if (!sc) return 0;
    if (sc.cut_s != null && sc.offset_s != null) return +(sc.offset_s - sc.cut_s).toFixed(2);  // rift-recorder: 0:00 lies offset_s - cut_s into the file (may be < 0)
    if (sc.loading_trimmed) return 0;
    const m = (sc.marks || []).find(x => x && x.t != null && x.game_s != null);
    return m ? +(m.t - m.game_s).toFixed(2) : 0;
  }

  /* ---------- file name: "2026-11-26 21-17 Rengar (NA1_4000001310).mp4" ---------- */
  function parseName(path) {
    const base = String(path || "").split("/").pop();
    const m = base.match(/^(\d{4}-\d\d-\d\d) (\d\d)-(\d\d) (.+?)(?: \(([A-Za-z0-9]+_\d+)\))?\.mp4$/i);
    return m ? { date: `${m[1]} ${m[2]}:${m[3]}`, champion: m[4], matchId: m[5] || null } : { date: null, champion: null, matchId: null };
  }

  /* ---------- Fortnite (contract 2026-12-08): sidecar "game":"fortnite" (the library entry may carry "game" too), file
     "<started> Fortnite.mp4" in <home>\Fortnite (or Kept\), match_id "", champion "Fortnite", queue 0. Its events are
     [{t: seconds from video start, kind: death|kill|knock|knocked, weapon?}]: kill / knock = by the player (Fortnite's replay
     file, parsed after the match), knocked = the player got knocked. Marks: t = game_s = seconds since start, so offset 0. */
  const FN_KINDS = { death: "Died", kill: "Eliminated a player", knock: "Knocked a player", knocked: "Got knocked" };
  function isFortnite(e) {
    if (!e) return false;
    const sc = e.sidecar || null;
    if (String(e.game || (sc && sc.game) || "").toLowerCase() === "fortnite") return true;
    if (sc && sc.game) return false;
    // a Fortnite file without a sidecar: the name says it (no League champion is called Fortnite)
    return /(^|\/)\d{4}-\d\d-\d\d \d\d-\d\d Fortnite\.mp4$/i.test(String(e.path || "")) || (!!sc && sc.champion === "Fortnite" && !sc.match_id);
  }
  function fnEvents(sc) {
    return ((sc && sc.events) || []).filter(x => x && isFinite(x.t) && FN_KINDS[x.kind]).map(x => ({ t: +x.t, kind: x.kind, weapon: x.weapon ? String(x.weapon) : "", credited: x.credited }))
      .sort((a, b) => a.t - b.t);
  }
  function fnSummary(sc, ev) {
    const sum = sc && sc.fortnite && typeof sc.fortnite === "object" ? sc.fortnite : null, n = k => ev.filter(x => x.kind === k).length;
    const pl = sum && isFinite(sum.placement) && sum.placement != null && +sum.placement > 0 ? Math.round(+sum.placement) : null;
    return { kills: sum && isFinite(sum.elims) && sum.elims != null ? Math.round(+sum.elims) : n("kill"), knocks: n("knock"), knocked: n("knocked"),
      deaths: ev.filter(x => x.kind === "death").map(x => x.t), elims: !!sum || ev.some(x => x.kind !== "death"), placement: pl };
  }
  function fnRow(e) {
    const sc = e.sidecar || null, fn = parseName(e.path), ev = fnEvents(sc);
    const recorded = sc && sc.recorded ? sc.recorded.replace(/ (\d\d)-(\d\d)$/, " $1:$2") : null;
    const n = k => ev.filter(x => x.kind === k).length;
    return {
      id: e.id, matchId: null, path: e.path, folder: e.folder, kept: !!e.kept, game: "fortnite",
      hasStats: false, champion: "Fortnite", championIcon: "", poster: "", opponent: null, opponentIcon: "", result: null,
      queueId: null, queue: "", date: recorded || fn.date || (e.modified ? localDate(Date.parse(e.modified)) : "1970-01-01 00:00"),
      durationS: sc && +sc.duration_s > 0 ? Math.round(+sc.duration_s) : null, kda: null, csPerMin: null,
      marks: ((sc && sc.marks) || []).length, notes: null, sidecar: sc,
      // kills / knocks exist only when the replay was read; without them the row shows deaths alone. The elim number is the
      // sidecar's "fortnite".elims (= the game's own count; contract 2026-12-08 00:30), else the kill events; placement or null
      fn: fnSummary(sc, ev),
    };
  }
  function fortniteGame(r) {
    const L = r.library || {}, sc = L.sidecar || null, row = fnRow(L);
    return {
      statless: true, fortnite: true, reason: "fortnite", lcu: null, id: L.id, matchId: null, game: "fortnite",
      champion: "Fortnite", championIcon: "", opponent: null, date: row.date, durationS: row.durationS, queue: "",
      offset: 0, video: { src: "../media/" + encodeURIComponent(L.id || ""), clipStartS: 0, posters: {} },
      audioTracks: [{ id: 1, name: "Mix" }], series: [], frames: [], players: [], kept: !!L.kept, fn: row.fn,
      events: fnEvents(sc).map(x => ({ t: x.t, game_s: x.t, kind: x.kind, weapon: x.weapon, credited: x.credited,
        label: FN_KINDS[x.kind] + (x.kind === "kill" && x.credited === false ? " (not in the game's elim count)" : "") + (x.weapon ? " · " + x.weapon : "") })),
      marks: ((sc && sc.marks) || []).filter(m => m && m.t != null).map(m => ({ t: +m.t, game_s: +m.t })),
      notes: (r.notes || []).map(n => ({ id: n.id, t: +n.t, text: n.text, created: n.created })),
    };
  }

  /* ---------- a library row from an /api/library entry ---------- */
  function libRow(e, d) {
    if (isFortnite(e)) return fnRow(e);
    const sc = e.sidecar || null, m = e.match || null, fn = parseName(e.path);
    const folderChamp = e.folder && !/^(unranked|kept)$/i.test(e.folder) ? e.folder : null;
    const champName = m ? d.champName(m.championId) : (sc && sc.champion) || fn.champion || folderChamp || "Unknown champion";
    const cid = m ? m.championId : d.champByName(champName);
    const recorded = sc && sc.recorded ? sc.recorded.replace(/ (\d\d)-(\d\d)$/, " $1:$2") : null;
    const date = m && m.gameCreation ? localDate(m.gameCreation) : recorded || fn.date || (e.modified ? localDate(Date.parse(e.modified)) : "1970-01-01 00:00");
    // the recording's own length (sidecar) beats the match's gameDuration: a Practice Tool clip is not the 20 min the match data says
    const scLen = sc && +sc.duration_s > 0 ? Math.max(1, Math.round(+sc.duration_s - videoOffset(sc))) : 0;
    const scQ = sc && sc.queue != null && sc.queue !== "" && isFinite(sc.queue) ? +sc.queue : null;
    const row = {
      id: e.id, matchId: e.matchId || (sc && sc.match_id) || fn.matchId, path: e.path, folder: e.folder, kept: !!e.kept,
      hasStats: !!m, champion: champName, championIcon: cid ? d.champIcon(cid) : "", poster: cid ? d.champSplash(cid) : "",
      // the queue: the cached match's, else the one the recorder wrote into the sidecar (new files since wave 3), else unknown
      opponent: null, opponentIcon: "", result: null, queueId: m ? m.queueId : scQ,
      queue: m ? queueName(m.queueId, true) : scQ != null ? queueName(scQ, true) : (/unranked/i.test(e.folder || "") ? "Unranked" : ""),
      date, durationS: scLen ? scLen : m ? m.gameDuration : null, kda: null, csPerMin: null,
      marks: ((sc && sc.marks) || []).length, notes: null, sidecar: sc,
    };
    if (m) {
      row.opponent = m.opponentChampionId ? d.champName(m.opponentChampionId) : null;
      row.opponentIcon = m.opponentChampionId ? d.champIcon(m.opponentChampionId) : "";
      row.result = m.win ? "Victory" : "Defeat";
      row.kda = [m.k, m.d, m.a];
      row.csPerMin = m.gameDuration ? r2(m.cs / (m.gameDuration / 60)) : 0;   // stats stay per match minute
    }
    return row;
  }

  /* ---------- the review view model from GET /api/game/<id> (port of build_demo_data.py) ---------- */
  function buildGame(r, d) {
    if (isFortnite(r.library)) return fortniteGame(r);
    const L = r.library || {}, sc = L.sidecar || null, fn = parseName(L.path);
    const OFFSET = videoOffset(sc);
    const marks = ((sc && sc.marks) || []).filter(m => m && m.t != null).map(m => ({ t: +m.t, game_s: m.game_s != null ? +m.game_s : +m.t - OFFSET }));
    const notes = (r.notes || []).map(n => ({ id: n.id, t: +n.t, text: n.text, created: n.created }));
    const video = { src: "../media/" + encodeURIComponent(L.id || ""), clipStartS: 0, posters: {} };
    const libGuess = libRow(L, d);
    const statless = reason => ({
      statless: true, reason, lcu: r.lcu || null, id: L.id, matchId: L.matchId || libGuess.matchId, champion: libGuess.champion,
      championIcon: libGuess.championIcon, opponent: null, date: libGuess.date, durationS: libGuess.durationS || null,
      queue: libGuess.queue, offset: OFFSET, video, audioTracks: [{ id: 1, name: "Mix" }], events: [], series: [], frames: [], players: [],
      marks, notes, kept: !!L.kept,
    });
    const G = r.game, T = r.timeline;
    if (!G) return statless(r.lcu === "client-closed" ? "client-closed" : r.lcu === "not-found" ? "not-found" : (L.matchId ? "no-data" : "no-match-id"));
    if (!Array.isArray(G.participants) || !T || !Array.isArray(T.frames) || !T.frames.length) return statless("no-timeline");

    const ps = {}; G.participants.forEach(p => { ps[p.participantId] = p; });
    const ident = {}; (G.participantIdentities || []).forEach(pi => { ident[pi.participantId] = pi.player || {}; });
    let ME = r.me && r.me.participantId && ps[r.me.participantId] ? r.me.participantId : null;
    if (!ME && sc && sc.champion) { const cid = d.champByName(sc.champion); const p = G.participants.find(x => x.championId === cid); if (p) ME = p.participantId; }
    if (!ME) return statless("no-me");
    const me = ps[ME], my_team = me.teamId;
    const enemies = G.participants.filter(p => p.teamId !== my_team);
    if (!enemies.length) return statless("no-opponent");
    const myLane = ((me.timeline || {}).lane || "").toUpperCase();
    let oppP = enemies.find(p => p.spell1Id === 11 || p.spell2Id === 11), oppBy = "smite";
    if (!oppP) { oppP = enemies.find(p => myLane && myLane !== "NONE" && ((p.timeline || {}).lane || "").toUpperCase() === myLane) || enemies[0]; oppBy = "lane"; }
    const OPP = oppP.participantId;
    const minutes = G.gameDuration / 60;
    const frames = T.frames;
    const ZERO = { minionsKilled: 0, jungleMinionsKilled: 0, totalGold: 0, xp: 0, level: 1 };
    const pf = (m, pid) => ((frames[Math.min(m, frames.length - 1)] || {}).participantFrames || {})[String(pid)] || ZERO;
    const cs_at = (m, pid) => { const f = pf(m, pid); return f.minionsKilled + f.jungleMinionsKilled; };
    const teamOf = pid => ps[pid] ? ps[pid].teamId : (pid <= 5 ? 100 : 200);
    const champ = pid => d.champName(ps[pid] ? ps[pid].championId : 0);
    const pids = Object.keys(ps).map(Number).sort((a, b) => a - b);

    const team_ids = pids.filter(pid => ps[pid].teamId === my_team);
    const team_gold = team_ids.reduce((a, p) => a + ps[p].stats.goldEarned, 0);
    const team_dmg = team_ids.reduce((a, p) => a + ps[p].stats.totalDamageDealtToChampions, 0);
    const team_kills = team_ids.reduce((a, p) => a + ps[p].stats.kills, 0);

    function player(pid) {
      const p = ps[pid], s = p.stats, id = ident[pid] || {};
      const cs = s.totalMinionsKilled + s.neutralMinionsKilled;
      const tk = pids.filter(q => ps[q].teamId === p.teamId).reduce((a, q) => a + ps[q].stats.kills, 0);
      return {
        id: pid, team: p.teamId, me: pid === ME, oppJungler: pid === OPP,
        name: pid === ME && id.gameName ? `${id.gameName}#${id.tagLine}` : champ(pid),
        champion: champ(pid), championIcon: d.champIcon(p.championId),
        level: s.champLevel, k: s.kills, d: s.deaths, a: s.assists,
        cs, csPerMin: r1(cs / minutes), gold: s.goldEarned,
        damage: s.totalDamageDealtToChampions, damagePerMin: Math.round(s.totalDamageDealtToChampions / minutes),
        kp: tk ? Math.round(100 * (s.kills + s.assists) / tk) : 0,
        vision: s.visionScore, wardsPlaced: s.wardsPlaced, wardsKilled: s.wardsKilled,
        controlWards: s.visionWardsBoughtInGame, damageTaken: s.totalDamageTaken,
        objectiveDamage: s.damageDealtToObjectives, ccSeconds: s.timeCCingOthers,
        items: [0, 1, 2, 3, 4, 5, 6].map(i => d.itemIcon(s["item" + i])),
        spells: [d.spellIcon(p.spell1Id), d.spellIcon(p.spell2Id)],
        keystone: d.rune(s.perk0), secondary: d.rune(s.perkSubStyle),
      };
    }
    const players = pids.map(player);
    const s = me.stats;

    // events on the video timeline
    const events = [];
    const MONSTER = { HORDE: "Void grubs", DRAGON: "Dragon", RIFTHERALD: "Rift Herald", BARON_NASHOR: "Baron", ATAKHAN: "Atakhan" };
    frames.forEach(f => (f.events || []).forEach(e => {
      const t = r1(e.timestamp / 1000 + OFFSET), game_s = r1(e.timestamp / 1000);
      const assists = e.assistingParticipantIds || [];
      if (e.type === "CHAMPION_KILL") {
        const kind = e.killerId === ME ? "kill" : e.victimId === ME ? "death" : assists.includes(ME) ? "assist" : null;
        if (kind) {
          const label = { kill: `Killed ${champ(e.victimId)}`, death: e.killerId ? `Killed by ${champ(e.killerId)}` : "Executed", assist: `Assist on ${champ(e.victimId)}` }[kind];
          const pos = e.position || {};
          events.push({ t, game_s, kind, label, x: pos.x || 0, y: pos.y || 0 });
        }
      } else if (e.type === "ELITE_MONSTER_KILL") {
        const sub = e.monsterSubType || "";
        let name = MONSTER[e.monsterType] || e.monsterType;
        if (e.monsterType === "DRAGON" && sub) name = title(sub.replace("_DRAGON", "")) + " dragon";
        // killerId 0 = no champion got the last hit (e.g. the Rengar game's herald at 19:45): side unknown, ours = null
        events.push({ t, game_s, kind: "objective", monster: e.monsterType, label: name,
          ours: e.killerId ? teamOf(e.killerId) === my_team : null, mine: e.killerId === ME || assists.includes(ME) });
      } else if (e.type === "BUILDING_KILL") {
        const lost_by_us = e.teamId === my_team;
        const what = e.buildingType === "INHIBITOR_BUILDING" ? "Inhibitor" : title((e.towerType || "TOWER").replace("_TURRET", "")) + " tower";
        events.push({ t, game_s, kind: "building", label: `${title((e.laneType || "").replace("_LANE", ""))} ${what.toLowerCase()}`, ours: !lost_by_us });
      }
    }));

    // per-minute series (me vs opposing jungler, and team gold difference)
    const series = frames.map((f, m) => {
      const mine = pf(m, ME), opp = pf(m, OPP);
      const tg = pids.filter(p => ps[p].teamId === my_team).reduce((a, p) => a + pf(m, p).totalGold, 0);
      const eg = pids.filter(p => ps[p].teamId !== my_team).reduce((a, p) => a + pf(m, p).totalGold, 0);
      return { min: m, goldDiffVsOpp: mine.totalGold - opp.totalGold, csDiffVsOpp: cs_at(m, ME) - cs_at(m, OPP),
        xpDiffVsOpp: mine.xp - opp.xp, teamGoldDiff: tg - eg, jungleCs: mine.jungleMinionsKilled, oppJungleCs: opp.jungleMinionsKilled };
    });
    // per-minute state of all 10 players (scoreboard at the cursor time)
    const frames_out = frames.map((f, m) => ({ min: m, players: pids.map(pid => { const q = pf(m, pid); const pos = q.position || {};
      return { id: pid, x: pos.x || 0, y: pos.y || 0, level: q.level, cs: q.minionsKilled + q.jungleMinionsKilled, gold: q.totalGold }; }) }));

    const deaths = events.filter(e => e.kind === "death");
    const my_obj = k => events.filter(e => e.kind === "objective" && e.monster === k && e.ours && e.mine).length;
    const team = {}; (G.teams || []).forEach(t => { team[t.teamId] = t; });
    const enemy_team = my_team === 100 ? 200 : 100;
    const obj = {};
    [["grubs", "hordeKills"], ["dragons", "dragonKills"], ["herald", "riftHeraldKills"], ["baron", "baronKills"], ["towers", "towerKills"]].forEach(([key, field]) => {
      obj[key] = { ours: (team[my_team] || {})[field] || 0, theirs: (team[enemy_team] || {})[field] || 0 };
    });
    [["grubs", "HORDE"], ["dragons", "DRAGON"], ["herald", "RIFTHERALD"], ["baron", "BARON_NASHOR"]].forEach(([key, mon]) => { obj[key].mine = my_obj(mon); });

    const LANES = { JUNGLE: "Jungle", TOP: "Top", MIDDLE: "Mid", MID: "Mid", BOTTOM: "Bot", BOT: "Bot" };
    const oppLane = ((oppP.timeline || {}).lane || "").toUpperCase();
    return {
      id: L.id, matchId: L.matchId || `${G.platformId}_${G.gameId}`, queueId: G.queueId, queue: queueName(G.queueId), queueShort: queueName(G.queueId, true),
      result: s.win ? "Victory" : "Defeat", date: localDate(G.gameCreation), durationS: libGuess.durationS || G.gameDuration, matchDurationS: G.gameDuration,
      patch: mm(G.gameVersion), side: my_team === 100 ? "Blue" : "Red",
      champion: champ(ME), role: LANES[myLane] || "", opponent: champ(OPP),
      oppRole: oppBy === "smite" ? "opposing jungler" : "opposing " + ((LANES[oppLane] || "").toLowerCase() || "player"),
      offset: OFFSET, video, audioTracks: [{ id: 1, name: "Mix" }], kept: !!L.kept,
      glance: {
        kda: [s.kills, s.deaths, s.assists],
        deaths: { total: s.deaths, before14: deaths.filter(x => x.game_s < 840).length, times: deaths.map(x => x.game_s) },
        vsOpp: { cs10: [cs_at(10, ME), cs_at(10, OPP)], cs15: [cs_at(15, ME), cs_at(15, OPP)],
          gold15: [pf(15, ME).totalGold, pf(15, OPP).totalGold], xp15: [pf(15, ME).xp, pf(15, OPP).xp] },
        firstClear: { jungleCsAt3: pf(3, ME).jungleMinionsKilled, fullClearBy3: pf(3, ME).jungleMinionsKilled >= 24,
          at5: pf(5, ME).jungleMinionsKilled, at8: pf(8, ME).jungleMinionsKilled, at10: pf(10, ME).jungleMinionsKilled },
        share: { gold: team_gold ? r1(100 * s.goldEarned / team_gold) : 0, damage: team_dmg ? r1(100 * s.totalDamageDealtToChampions / team_dmg) : 0,
          damagePerMin: Math.round(s.totalDamageDealtToChampions / minutes) },
        objectives: obj,
        csPerMin: r2((s.totalMinionsKilled + s.neutralMinionsKilled) / minutes),
        kp: team_kills ? Math.round(100 * (s.kills + s.assists) / team_kills) : 0,
        vision: s.visionScore, visionPerMin: r2(s.visionScore / minutes),
      },
      players, events, series, frames: frames_out, marks, notes,
    };
  }

  /* a library row's numbers from a full view model (when /api/game brought stats the library entry didn't have) */
  function rowFromGame(row, g) {
    if (!g || g.statless) return row;
    const me = g.players.find(p => p.me), opp = g.players.find(p => p.oppJungler);
    return Object.assign(row, { hasStats: true, champion: g.champion, championIcon: me.championIcon, opponent: g.opponent, opponentIcon: opp.championIcon,
      result: g.result, queueId: g.queueId, queue: g.queueShort, date: g.date, durationS: g.durationS, kda: g.glance.kda.slice(), csPerMin: g.glance.csPerMin });
  }

  const API = { dd, makeDD, buildGame, libRow, isFortnite, fortniteGame, fnRow, fnSummary, FN_KINDS, rowFromGame, videoOffset, parseName, queueName, localDate, countsForStats, RIFT_QUEUES, MODES, modeOf };
  if (typeof module === "object" && module.exports) module.exports = API; else root.RiftModel = API;
})(typeof window !== "undefined" ? window : globalThis);
