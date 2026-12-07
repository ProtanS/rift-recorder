# rift-recorder settings (one file for the recorder and the review app)

Jason, 2026-12-01: "a settings panel inside of this app that I can use to edit any of the parameters of the recorder,
of everything. Just a settings panel to use for the whole thing."

## File
`%USERPROFILE%\.rift-recorder\settings.json` (never AppData: MSIX). Missing file or missing keys = the defaults below
(today's built-in constants), so the recorder behaves exactly as now until something is changed. Unknown keys are kept
when saving (forward compatible). Written atomically (temp + rename). Schema version field `"v": 1`.
Rust: `rift_core::settings::{Settings, load(path), save(path), defaults(), validate()}` (serde, `#[serde(default)]`
on every struct). The recorder reads it at the START OF EACH GAME (and at launch), never mid-recording; the review app
reads it when it opens and on every Settings page load.

## Keys (default → allowed)
recording:
- `home`: "" → "" (= `%USERPROFILE%\Videos\Rift Recorder`, created by the recorder) or an existing folder (champion
  folders, Unranked, Kept live in it). A folder that doesn't exist falls back to the default.
- `leagueFolder`: "" → "" (= found by itself: `C:\Riot Games\League of Legends`, then the League folders in
  `C:\ProgramData\Riot Games\RiotClientInstalls.json`) or the existing folder that holds League's `lockfile`
- `championCapGB`: 200 → 20..4000 (oldest unkept ranked recordings deleted past this)
- `unrankedKeep`: 3 → 0..50 (newest N unranked games kept)
- `recordQueues`: {"rankedSolo": true, "rankedFlex": true, "normal": true, "aram": true, "arena": true, "other": true}
  (replays/spectate are never recorded)
- `markKey`: "F3" → F1..F12 (RegisterHotKey, no modifiers)
- `trimLoadingScreen`: true
video (NVENC H.264, applies from the next game):
- `cq`: 22 → 15..35 (lower = better quality, bigger files)
- `maxMbps`: 12 → 4..60
- `fps`: 60 → 30 | 60
- `keyframeSeconds`: 1 → 1..4
- `captureCursor`: true (draw the mouse cursor into the recording)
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
- `streamConsolePing`: false (each mark press also sends the UDP datagram `clip` to 127.0.0.1:47811)
- `fpsLog`: false (each game: `<state>\fps\current.json` + `schtasks /run /tn "League FPS Log"`, plus rec_start/rec_stop
  events; for an external FPS logger)
- `discordAlerts` (until 2026-12-01): no longer read; an old file keeps it as an unknown key
review (used only by the review app):
- `leadDeath`: 8, `leadKill`: 5, `leadNote`: 3, `leadMark`: 10 (seconds before the moment a jump lands; 0..30)
- `defaultAudio`: "Mix" → Mix | Game | Game+Discord | Game+Spotify | Game+Spotify+Discord
- `defaultSpeed`: 1 → 0.25 | 0.5 | 1 | 1.5 | 2
- `timelineInFullscreen`: false (the big timeline open by default in full screen)
- `openOn`: "library" → library | lastGame

## Review exe API (crates/review)
- `GET /api/settings` → `{"settings": {...full, defaults filled in}, "defaults": {...}, "path": "...", "recorderReads": [list of keys the installed recorder honours, from the recorder's own published file if present, else []]}`
- `PUT /api/settings` body = full settings → validates (400 with `{"error", "field"}`), saves, returns the saved object.
- `recorderReads`: the recorder writes `%USERPROFILE%\.rift-recorder\settings-supported.json` (`{"version": "...", "keys": [...]}`) at launch, so the panel can mark settings the running recorder doesn't honour yet as "not used by the recorder yet" instead of pretending.

## Panel (ui/review)
A gear button in the title bar → Settings view with sections Recording / Video / Audio / Integrations / Review; each
field shows its default and a one-line why; "Applies from the next game" on recorder fields; Save / Revert / Reset section
to defaults; unsaved-changes guard; keys not in recorderReads are shown with a small "recorder update needed" tag.
