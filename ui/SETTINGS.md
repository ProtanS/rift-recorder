# rift-recorder settings (one file for the recorder and the review app)

Jason, 2026-12-01: "a settings panel inside of this app that I can use to edit any of the parameters of the recorder,
of everything. Just a settings panel to use for the whole thing."

## File
`%USERPROFILE%\.rift-recorder\settings.json` (never AppData: MSIX). Missing file or missing keys = the defaults below
(today's built-in constants), so the recorder behaves exactly as now until something is changed. Unknown keys are kept
when saving (forward compatible). Written atomically (temp + rename). Schema version field `"v": 1`.
Rust: `rift_core::settings::{Settings, load(path), save(path), defaults(), validate()}` (serde, `#[serde(default)]`
on every struct). The recorder reads it at the START OF EACH GAME (and at launch), never mid-recording; the review app
reads it when it opens and on every Settings page load. EXCEPTION (2026-12-08): `recording.enabled`, `recording.games` and
`recording.recordQueues` apply LIVE: the recorder looks at the file's modified time + size once a second and re-reads it
only when that changed. The tray menu and the review window both write it (the tray changes ONE key: it re-reads the
file right before, writes atomically, and a file it cannot parse is left alone).

## Keys (default → allowed)
recording:
- `enabled`: true (master switch: false = record nothing, any game; a recording in progress stops and is saved now)
- `games`: {"league": true, "fortnite": true} (per-game switches, live; unknown sub-keys survive)
- `home`: "" → "" (= `%USERPROFILE%\Videos\Rift Recorder`, created by the recorder) or an existing folder (champion
  folders, Unranked, Kept live in it). A folder that doesn't exist falls back to the default.
- `leagueFolder`: "" → "" (= found by itself: `C:\Riot Games\League of Legends`, then the League folders in
  `C:\ProgramData\Riot Games\RiotClientInstalls.json`) or the existing folder that holds League's `lockfile`
- `championCapGB`: 200 → 20..4000 (oldest unkept ranked recordings deleted past this)
- `unrankedKeep`: 3 → 0..50 (newest N unranked games kept)
- `fortniteCapGB`: 100 → 10..4000 (oldest Fortnite recordings in `<home>\Fortnite` deleted past this; Kept is never touched;
  the League caps never count the Fortnite folder)
- `recordQueues`: {"rankedSolo": true, "rankedFlex": true, "normal": true, "aram": true, "arena": true, "other": true}
  (replays/spectate are never recorded)
- `trimLoadingScreen`: true
video (NVENC H.264, applies from the next game):
- `cq`: 22 → 15..35 (lower = better quality, bigger files)
- `maxMbps`: 12 → 4..60
- `fps`: 60 → 30 | 60
- `keyframeSeconds`: 1 → 1..4
- `captureCursor`: true (draw the mouse cursor into the recording)
- `dynamic` (object, "Dynamic quality" in the panel; read when a game starts, a game keeps what it started with): when
  something else competes for the GPU (Discord Go Live, a stream, 2026-12-09: the file came out at ~15 fps) the recorder
  steps down a ladder instead of skipping frames in bursts, and back up when it recovers. Level 0 = full quality; each
  enabled step adds one level, cheapest first, and a level keeps the steps below it. Every change is logged ("dynamic: down
  at t=..., level 1 (preset p2) after 3 s overloaded: ...") and counted in the recording summary (`dynamic_changes`,
  `seconds_per_level`).
  - `enabled`: true
  - `steps`: ["preset", "framerate"] → any subset of ["preset", "resolution", "framerate"], always taken in this order:
    `preset` = the NVENC preset P5 → `fastPreset` (no visible change), `resolution` = the picture scaled down to `lowHeight`
    on the GPU (opt-in, off by default: with audio tracks, Chromium playback stalled for good after a size switch in 2 of 3
    test runs), `framerate` = encode every Nth tick, evenly (60 → `lowFps`)
  - `triggerSeconds`: 3 → 1..30 (consecutive overloaded seconds before one step down; a second is overloaded when ticks were
    dropped, more than a quarter were late, the encode p50 is over half a frame, or, once the game clock has started (or after
    180 s), the capture delivered fewer than fps frames with more than fps/3 repeats: a loading screen draws few frames itself)
  - `recoverSeconds`: 30 → 5..600 (consecutive healthy seconds before one step up; a step up that is followed by a step down
    within 60 s doubles the next wait, at most x16 and never over 600 s)
  - `fastPreset`: "p2" → p1 | p2 | p3 | p4
  - `lowHeight`: 1080 → 720..1440 (skipped when the capture is not taller)
  - `lowFps`: 30 → 20..60 (skipped when not below `fps`)
  - `forceLevel`: absent/null → 0..3. TEST ONLY, hidden in the panel, not written by default: start at this ladder level (a
    number past the top = the top) and never move. Another test-only key, `injectOverload: [from_s, to_s]`, counts those
    recording seconds as overloaded (`rift-recorder record --testsrc --settings FILE`).
  An overloaded recording second is any of: ticks dropped; more than fps/4 late ticks; encode() median over half a frame
  interval; capture delivered fewer distinct frames than fps while more than fps/3 encoded frames were repeats (exact rule:
  `live::dynamic::overload_reasons`). A healthy second is none of those.
audio (WASAPI process loopback):
- `spotifyExe`: "Spotify.exe", `discordExe`: "Discord.exe" (process names for tracks 3 and 4)
- `micInMix`: true
integrations:
All off by default: a first run talks to nothing outside the PC.
Not in the review window's Settings panel (removed 2026-12-06: one person's setup); set by hand in the file. The panel
PUTs the whole file it read, so these keys survive its saves.
- `alertCommand`: "" → a command line (program + arguments, double quotes group). Run once per alert with one JSON line
  on stdin: `{"event":"set","key":"rift-recorder:<key>","text":"rift-recorder: ..."}` or `{"event":"clear","key":...}`;
  exit code 0 = delivered. The same key at most every 6 h. Empty = no alerts. Test: `rift-recorder alert-test`.
  The recorder's log shows only `(set)`, never the command (it may hold a webhook token).
- `fpsLog`: false (each game: `<state>\fps\current.json` + `schtasks /run /tn "League FPS Log"`, plus rec_start/rec_stop
  events; for an external FPS logger)
- `discordAlerts` (until 2026-12-01): no longer read; an old file keeps it as an unknown key
review (used only by the review app):
- `leadDeath`: 8, `leadKill`: 5, `leadNote`: 3, `leadMark`: 10 (seconds before the moment a jump lands; 0..30)
- `defaultAudio`: "Mix" → Mix | Game | Game+Discord | Game+Spotify | Game+Spotify+Discord
- `defaultSpeed`: 1 → 0.25 | 0.5 | 1 | 1.5 | 2
- `timelineInFullscreen`: false (the big timeline open by default in full screen)
- `openOn`: "library" → library | lastGame

## status.json (written by the recorder, read by the review window)
`%USERPROFILE%\.rift-recorder\status.json`, written atomically on every state change and at least every 15 s:
`{"v":1,"pid","updated"(unix ms),"state":"off|idle|recording|finishing","game":null|"league"|"fortnite","since"(unix ms),
"enabled","games":{"league","fortnite"},"fortniteFound"}`. `GET /api/recorder` returns it plus `"running"` (the pid is a live
rift-recorder.exe, or `updated` is under 90 s old), or `{"running": false}` without the file.

## Fortnite recordings
`<home>\Fortnite\<started> Fortnite.mp4` + `<same>.json`: `match_id` "", `champion` "Fortnite", `queue` 0, `"game": "fortnite"`,
`events`: `[{"t": <seconds from video start>, "kind": "death"}]` (the log's death lines; kills are not in the log), `marks`
as for League (`t` = `game_s` = seconds since the recording started). The library JSON of every game has `"game"`
("fortnite" | "league"). Test aids: env `RIFT_SETTINGS` (another settings file; status.json lands next to it) and
`RIFT_FORTNITE_LOG` (another FortniteGame.log).

## Review exe API (crates/review)
- `GET /api/settings` → `{"settings": {...full, defaults filled in}, "defaults": {...}, "path": "...", "recorderReads": [list of keys the installed recorder honours, from the recorder's own published file if present, else []]}`
- `PUT /api/settings` body = full settings → validates (400 with `{"error", "field"}`), saves, returns the saved object.
- `recorderReads`: the recorder writes `%USERPROFILE%\.rift-recorder\settings-supported.json` (`{"version": "...", "keys": [...]}`) at launch, so the panel can mark settings the running recorder doesn't honour yet as "not used by the recorder yet" instead of pretending.

## Panel (ui/review)
A gear button in the title bar → Settings view with sections Recording / Video / Audio / Integrations / Review; each
field shows its default and a one-line why; "Applies from the next game" on recorder fields; Save / Revert / Reset section
to defaults; unsaved-changes guard; keys not in recorderReads are shown with a small "recorder update needed" tag.
