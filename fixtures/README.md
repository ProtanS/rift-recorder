# fixtures

Test inputs for crates/league (`cargo test -p rift-league`). Every file is listed here with what it is.

## raw/ : real captures (2026-10 to 2026-11), player names, ids and game ids replaced by fakes

| File | What it is | Used by |
|---|---|---|
| `recorder.log` | recorder.py's own log, 1101 lines, 2026-10-07 to 2026-11-30 (Eastern local time). 87 recorded games, 118 "switched off, not recording" skips, 1 replay/spectate skip, 58 app restarts. | `replay.rs` (every game) |
| `lcu-gameflow-phase.json` | `/lol-gameflow/v1/gameflow-phase` answer: `"None"` | `lcu.rs` |
| `lcu-gameflow-session-idle.json` | `/lol-gameflow/v1/session` 404 error body (no session) | `lcu.rs` |
| `lcu-match-history.json` | `/lol-match-history/v1/products/lol/current-summoner/matches`: 3 Practice Tool games (queue 3140) | `lcu.rs` |
| `lcu-game-4000001408.json`, `lcu-game-4000001415.json`, `lcu-game-4000001422.json` | `/lol-match-history/v1/games/{id}` for the 3 Practice Tool games | `lcu.rs` |
| `lcu-game-timeline-4000001408.json`, `-4000001415.json`, `-4000001422.json` | `/lol-match-history/v1/game-timelines/{id}` for the same games. The last frame of 4000001415 is at 5627 ms (quirk of the real file) | `lcu.rs` (shape only) |
| `lcu-games-4000001310-ranked.json` | `/games/{id}` of a real ranked solo game (queue 420, CLASSIC), the one the sidecar is for | `lcu.rs` |
| `lcu-game-timelines-4000001310-ranked.json` | its timeline (30 frames) | `lcu.rs` (shape only) |
| `sidecar-NA1_4000001310.json` | the sidecar recorder.py wrote for that game (Rengar, offset 20.1 s in the log) | `replay.rs` |

## raw/ : Riot's official samples (downloaded from static.developer.riotgames.com)

| File | Source | Used by |
|---|---|---|
| `liveclientdata_sample.json` | `https://static.developer.riotgames.com/docs/lol/liveclientdata_sample.json` (allgamedata sample) | `live.rs` (`my_champion`) |
| `liveclientdata_events.json` | `https://static.developer.riotgames.com/docs/lol/liveclientdata_events.json` (15 events, no GameEnd) | `live.rs` (`events`) |

## raw/ : hand-made (not captured; field names from R4, values invented)

| File | What it stands for |
|---|---|
| `lockfile-handmade.txt` | a lockfile with a fake password (`TEST-ONLY-PASSWORD`) |
| `lcu-gameflow-session-inprogress-handmade.json` | a live session with `gameData` (field names from R4, not a real capture) |
| `liveclientdata-gamestats-handmade.json` | `/gamestats` answer (`gameTime` 20.1; shape from Riot's docs example) |
| `lcu-ws-frames-handmade.txt` | WAMP frames (opcode 8 events and one opcode 5 subscribe); the first line is the example from the brief |

NOT FOUND: no real live-session capture with `gameData` and no real `/gamestats` capture exists in the saved fixtures.
