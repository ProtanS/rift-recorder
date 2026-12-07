# rift-review: the contract between the review exe (crates/review) and the UI (ui/review)

Decided 2026-11-30 by the phase-5 orchestrator. Both builders code against this; change it only through the orchestrator.

## Process
- `rift-review.exe` (crate `crates/review`, workspace member) is a normal app window, started on demand (Start menu / the
  recorder's tray "Open review" item later). One instance: a second start focuses the first window and exits.
- It starts a tiny HTTP server on `127.0.0.1:<ephemeral port>` (never 0.0.0.0) and opens a frameless WebView2 window
  (wry + tao, or tauri 2 if that builds more easily on the desktop's gnu toolchain) at
  `http://127.0.0.1:<port>/<token>/review/index.html`, `<token>` = 32 random hex chars per run; any request without the
  token prefix gets 404. When the window closes the process exits (0 MB when closed).
- Window: 1600x960 default, min 1280x760, remembers size/position/maximised in the state folder; title "rift-recorder".
  Frameless: the page draws the title bar; `-webkit-app-region: drag` on it (or the API below) moves the window.

## Paths
- Recordings home: `G:\LeagueReview` (`rift_core::config` ORIGINALS). Games: `*.mp4` directly in it and in each
  `<Champion>\`, `Unranked\`, `Kept\` folder (skip dot-folders like `.review`, `.recording`). Sidecar = same path with
  `.json` (rift_core::sidecar::Sidecar: match_id "NA1_<gameId>", champion, recorded "YYYY-MM-DD HH-MM", duration_s,
  loading_trimmed, original, marks[{t, game_s}], optional events). A video without a sidecar is still listed (match_id
  from the file name `... (NA1_123).mp4` if present).
- State folder: `%USERPROFILE%\.rift-recorder\review\` (never AppData): `matches\<matchId>.game.json` +
  `.timeline.json` (cached raw LCU answers), `notes\<matchId>.json`, `tracks\<matchId>\<n>.m4a`, `window.json`, `review.log`.

## HTTP API (all under `/<token>`; JSON is UTF-8; errors = status + `{"error": "..."}`)
- `GET /review/...` static UI files (embedded in the exe with include_dir from `ui/review` and `ui/demo/assets` is NOT
  needed: icons come from Data Dragon over https).
- `GET /api/library` → `{"home": "G:\\LeagueReview", "games": [ {"id": "<stable id = match_id or file stem>",
  "matchId": "NA1_..."|null, "path": "<relative to home, / separators>", "folder": "Rengar"|"Unranked"|"Kept"|"",
  "kept": bool, "sizeBytes": n, "modified": "ISO-8601", "sidecar": {...raw sidecar...}|null,
  "match": {...trimmed summary...}|null } ], "disk": {"usedBytes": n, "freeBytes": n, "capBytes": 200e9} }`
  `match` (only when the cached game JSON exists) = `{"queueId", "gameDuration", "gameCreation", "win": bool,
  "championId", "k", "d", "a", "cs", "opponentChampionId"|null}` for the local player (see "me" below). Newest first.
- `GET /api/game/<id>` → `{"library": <the library entry>, "game": <raw LCU /lol-match-history/v1/games/{gameId}>|null,
  "timeline": <raw LCU /lol-match-history/v1/game-timelines/{gameId}>|null, "me": {"puuid", "participantId"}|null,
  "notes": [ ... ], "lcu": "ok"|"client-closed"|"not-found"}`. If not cached: fetch both from the League client (lockfile,
  rift_league helpers) and cache; if the client is closed, return nulls with lcu "client-closed" (the UI shows the video
  and marks without stats, and says "open the League client to load stats").
  "me": the participant whose puuid = current summoner puuid (`/lol-summoner/v1/current-summoner`), cached with the game;
  fallback: the participant whose championId matches the sidecar's champion.
- `GET /api/notes/<id>` → `[{"id","t","text","created"}]`; `POST /api/notes/<id>` body `{"t", "text"}` → the new note;
  `PUT /api/notes/<id>/<noteId>` `{"text"}`; `DELETE /api/notes/<id>/<noteId>`. Saved atomically (temp + rename).
- `POST /api/keep/<id>` `{"kept": true|false}` → moves the mp4 + json into `Kept\` (true) or back to `<Champion>\`
  (or `Unranked\` when the sidecar says so / unknown champion) (false); same drive = rename. Returns the new library entry.
  Refuses (409) while that file is being written (`.recording`/finalising) or open elsewhere.
- `GET /media/<id>` → the mp4 with HTTP Range support (206, Accept-Ranges, Content-Range; open-ended ranges answered in
  ≤ 8 MB pieces; video/mp4). Never reads a whole file into memory.
- `GET /api/tracks/<id>` → `[{"n":1,"name":"Mix"},{"n":2,"name":"Game"},{"n":3,"name":"Spotify"},{"n":4,"name":"Discord"}]` (a 5th track is "Voice + client" on rift-recorder files since wave 3)
  from ffprobe (audio stream count; names by position). `GET /media/<id>/track/<n>.m4a` → that audio track, extracted
  once with `ffmpeg -i <mp4> -map 0:a:<n-1> -c copy` into the tracks cache (ffmpeg found on PATH like crates/app's
  workers.rs), then served with Range support. Track 1 (Mix) = the video's own first audio track: never extracted.
- `POST /api/window/<action>` minimize | maximize | restore | close | drag (start a window drag) | fullscreen | unfullscreen (OS window covers the monitor; the page calls them on fullscreenchange) for the page's title bar.
- `POST /api/window/resize/<dir>` dir = n | s | e | w | ne | nw | se | sw: starts a window resize from that edge (call on mousedown of the page's edge handles).
- `GET /api/settings` → `{"settings", "defaults", "path", "recorderReads": [...]}`; `PUT /api/settings` (full settings body) validates
  (400 `{"error","field"}`, field like `video.cq`), saves atomically, returns the same shape. Spec: ui/SETTINGS.md; `recorderReads` from `settings-supported.json` or `[]`.
- `GET /api/status` → `{"recorder": "idle"|"recording"|"unknown", "version"}` (recorder state: unknown is fine for v1).

## UI side (ui/review/app.js)
- Real mode when `location.pathname` contains `/review/` under a token (or `?api=1`): fetch the API. Demo mode
  (`?state=...` with `../demo/data/demo.js`) keeps working for screenshots.
- Builds the same view model as `ui/demo/build_demo_data.py` from the raw LCU JSON in JS (port that logic: opposing
  jungler by Smite (spell 11), ELITE_MONSTER_KILL killerId 0 = side unknown, video t = game_s + offset where offset =
  0 when loading_trimmed, else the sidecar marks' t - game_s if any, else 0).
- Icons from `https://ddragon.leagueoflegends.com/cdn/<version>/...` (version = newest in versions.json whose major.minor
  matches the game's gameVersion, else newest); champion/item/rune/spell data from the same CDN, cached in localStorage.
- Audio picker: Mix = the video's own audio. Any other set: mute the video and play one <audio> per picked track from
  `/media/<id>/track/<n>.m4a`, kept in sync with the video (correct when drift > 0.08 s).
