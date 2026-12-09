# rift-recorder

A small Windows tray app that records every League of Legends game and every Fortnite match by itself, and a review
window to watch them back with the game's own timeline: kills, deaths, objectives, your notes, and clips you cut to share.

- **Records without touching the game.** The picture comes from Windows.Graphics.Capture of the League window (no
  hook, no injection, nothing loaded into League). It is encoded on your NVIDIA GPU (NVENC H.264) and written as a
  crash-safe fragmented MP4: if the PC crashes mid-game, everything up to the last second is still playable.
- **One audio track per program.** Track 1 *Mix* (game + Spotify + Discord + your mic), 2 *Game*, 3 *Spotify*,
  4 *Discord*, 5 *Voice + client* (the Riot Client, which plays League voice chat and client sounds; not in the Mix),
  each captured from that program alone (WASAPI process loopback). In review you can play the game without your
  music or your call.
- **Starts and stops by itself.** It watches the League client: a game starts recording when it starts and is
  finished, trimmed past the loading screen and filed under its champion when it ends. Replays and spectated games
  are never recorded. Which game modes to record is a setting.
- **Fortnite too.** Each Battle Royale match is recorded from its first frame to the end screen into its own file in
  `Fortnite\`, with the same audio tracks (Mix, Game, Spotify, Discord). Your death is marked from the game log. Kills and
  knocks come from Fortnite's own replay file, so they need Fortnite's replay recording on (see [Fortnite](#fortnite)).
- **On/off switch.** A tray menu to turn recording off, or just League or just Fortnite, without quitting; it takes
  effect within a second, and a recording in progress is stopped and saved.
- **Clips.** In the review window, trim any moment of a recording into its own MP4 (exact frame, no re-encode, saved in
  seconds) and copy it straight into Discord. Clips live in `Clips\` and are never deleted by the disk caps.
- **Disk caps.** Ranked games are kept up to a size you choose (200 GB by default, oldest deleted first); only the
  newest few unranked games are kept. Anything you star (move into `Kept`) is never deleted.
- **Review window** (`rift-review.exe`): a library of your games by champion with results and stats, split by queue
  (Ranked Solo/Duo, Flex, ARAM, ...), a player with a
  scrub bar showing kills, deaths and objectives from the League client's match history, jump to the next death with
  `D`, notes stamped at the moment, audio track switching, frame stepping, and a settings page for everything above.

![The review window: a ranked game with the timeline of deaths, kills, objectives and notes under the video](docs/screenshots/review.png)

| Library (split by queue) | Settings |
|---|---|
| ![Library of games with results, K/D/A, and CS](docs/screenshots/library.png) | ![Settings, video section](docs/screenshots/settings.png) |

Screenshots: real games in the review window (demo mode).

It was written for one player's setup and is shared as-is for friends; it has been used daily on one PC
(Windows 11, NVIDIA RTX GPU) since November 2026. See [Limits](#limits) before you install.

## Requirements

| What | Why |
|---|---|
| Windows 11 (tested). Windows 10 2004 or newer should work but is untested: Windows 10 may draw a yellow border around the captured window and capture less smoothly. | Windows.Graphics.Capture borderless capture, process-loopback audio |
| An **NVIDIA GPU** with a current driver | Video is encoded with NVENC only. AMD and Intel GPUs can't record yet ([Limits](#limits)). |
| [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) | The review window. Already installed on Windows 11 and on most up-to-date Windows 10 PCs. |
| [FFmpeg](https://ffmpeg.org/) (`ffmpeg.exe` and `ffprobe.exe` on `PATH`), optional | Not needed. The review window switches audio tracks with its own code, and the recorder reads a file's length itself. FFmpeg is only a fallback for a file that code can't read, and it cuts the loading screen from a recording the recorder did not cut itself (a job left by an older version). Recording itself does not need it. |
| League of Legends, installed anywhere | The recorder reads the client's `lockfile` (found by itself; a setting if not). |

### Installing FFmpeg (optional)

FFmpeg is not included. If you want it, install it yourself, for example:

```
winget install Gyan.FFmpeg
```

then sign out and back in (or restart) so the recorder sees the new `PATH`. FFmpeg is a separate program under its own
licence (LGPL 2.1 or later; the common Windows builds, such as the one above, are GPL because they include GPL parts).
rift-recorder only runs it as a separate program and does not link to it or ship it.

## Install

1. Download `rift-recorder-<version>-windows-x64.zip` from the [Releases](../../releases) page.
2. Unzip it to a folder of your own, for example `C:\Users\<you>\rift-recorder`. Keep the three files together:
   `rift-recorder.exe`, `rift-review.exe`, `WebView2Loader.dll`.
3. Double-click `rift-recorder.exe`. A diamond icon appears in the tray (click the `^` arrow if it's hidden). That's it:
   your next game is recorded.
4. To start it with Windows: press `Win+R`, type `shell:startup`, and put a shortcut to `rift-recorder.exe` in the folder
   that opens.

The binaries are not code-signed, so Windows SmartScreen may warn the first time ("More info" → "Run anyway"). If
you'd rather not trust a download, [build it yourself](#building-from-source); it takes a few minutes.

### Where things go

| What | Where |
|---|---|
| Recordings | `%USERPROFILE%\Videos\Rift Recorder\<Champion>\`, `Unranked\`, `Fortnite\`, `Kept\` (setting *Recordings folder*) |
| Settings | `%USERPROFILE%\.rift-recorder\settings.json` (edit it in the review window: gear icon or `Ctrl+,`) |
| Recorder log, queue, crash info | `%USERPROFILE%\.league-recorder\` (tray menu → *Open log*) |
| Review window's notes and cache | `%USERPROFILE%\.rift-recorder\review\` |

Nothing is stored in AppData and there is no telemetry. The only network traffic: the League client on your own PC
(127.0.0.1); champion icons from Riot's public Data Dragon CDN in the review window; a once-a-day check of this
project's GitHub releases for a newer version (nothing about you is sent); and the feedback box, only when you press
Send ([Feedback and updates](#feedback-and-updates)).

## Using it

- **Tray icon:** lavender = waiting, red = recording, amber = finishing a file, grey = recording is off. Right-click for
  the menu: *Recording on*, *Record League*, *Record Fortnite* (tick or untick; the same switches are in the review
  window's Recorder menu), then open the recordings folder, the log, the review window, or quit. Double-click opens the
  review window.
- **After the game:** open the review window. Pick a game; the bar under the video shows kills, deaths, objectives and
  your notes. `Space` play/pause (always, also right after you clicked a marker or a row), `←`/`→` 5 s, `,`/`.` one frame, `D`/`Shift+D` next/previous death, `N` write a note at
  this moment, `F` full screen, `T` the big timeline, `[`/`]` speed, `M` mute, `Backspace` back to before the last
  jump. The audio track is picked in the player.
- **Clips:** press `C` (or the scissors) at a moment, drag the two handles (or `I`/`O` for in/out), pick the sound
  (Mix, Game only, ...), name it, `Enter` to save. Hover a kill or death on the timeline for *Clip this*. The *Clips*
  tab in the library plays them; *Copy for Discord* puts the file on the clipboard, so `Ctrl+V` in Discord attaches it.
  A 30 s clip at the default quality is about 45 MB.

## Fortnite

- **What is recorded:** each Battle Royale match, from the loading into the match until the end screen (or until you
  leave to the lobby), one file per match: `Fortnite\<date time> Fortnite.mp4`. The lobby is not recorded. The recorder
  finds the match from Fortnite's own log file (`%LOCALAPPDATA%\FortniteGame\Saved\Logs\FortniteGame.log`), not from
  the game's memory, and captures the game window through Windows like League. One game at a time: whichever started
  first is recorded.
- **Deaths** are marked from the log. **Kills and knocks** (with the weapon) and your placement come from the replay
  file Fortnite writes after the match, so turn on Fortnite's replay recording: *Settings > Game > Replays*
  (*Record Replays*). With it off you still get the video, and your death, just no kills.
- **Sound:** Fortnite mutes its own audio while its window is not in front, unless its background-audio option is on
  (*Settings > Audio*). Alt-tab away mid-match and the *Game* track goes quiet in the recording too.
- **Disk:** the `Fortnite\` folder has its own cap (`recording.fortniteCapGB`, 100 GB by default, oldest first), apart from
  League's. Games you move into `Kept` are never deleted.

## Feedback and updates

- **Bug or suggestion:** the bug icon in the review window's title bar. Pick Bug or Suggestion, write it, press Send; it
  goes straight to the author. "Attach diagnostics" is on by default for a bug, and *See what's sent* shows the exact text
  first: versions, your settings (the alert command blanked), and the last lines of the two logs, with your user name and
  folder paths removed. Nothing is sent until you press Send.
- **Updates:** the recorder checks this project's GitHub releases once a day. A newer version is downloaded, checked
  against its published hash and its Ed25519 signature (the public keys are built into the app, so a hijacked GitHub account
  alone cannot ship an update; an unsigned or wrongly signed update is refused), and installed by itself when nothing is recording and no game is running; recordings and
  settings are never touched. Turn it off in Settings (*Updates > automatic*): the update is then only downloaded and a
  green button in the review window installs it. An open review window keeps running the old copy until you press
  *Restart to update*.

## Settings

All in one file, `%USERPROFILE%\.rift-recorder\settings.json`, edited in the review window. The recorder reads it when
it starts and at the start of each game. Every key and its range: [`ui/SETTINGS.md`](ui/SETTINGS.md).

Optional connections, **all off by default** and not shown in the review window (they are for one particular setup);
set them by hand in `settings.json` under `integrations`. The review window keeps them as they are when it saves:

- *Command to run when something fails* (`integrations.alertCommand`): any program, run with one line of JSON on its
  input (`{"event":"set","key":"rift-recorder:record-failed","text":"..."}`, later `{"event":"clear",...}`). For example
  a small PowerShell script that posts `text` to a Discord webhook. Test it with `rift-recorder.exe alert-test`.
- *Hand games to an FPS logger* (`integrations.fpsLog`): for an external frame-time logger; leave it off.

## How it works

```
League window ──WGC──▶ D3D11 texture ──NVENC H.264──┐
League / Spotify / Discord ──process loopback──┐    ├──▶ fragmented MP4 (.part, 1 s fragments) ──▶ MP4 (faststart)
your mic ──WASAPI──────────────────────────────┴─AAC┘                     crash ─▶ `recover`
League client (lockfile, 127.0.0.1) ──▶ game start/stop, queue, champion, match id ──▶ file name and folder
Live Client API (127.0.0.1:2999) ──▶ game clock (trim the loading screen), events
```

| Crate | What |
|---|---|
| `crates/app` | `rift-recorder.exe`: tray, supervisor (one tick per second, unit-tested without Windows), recording session, finaliser |
| `crates/capture` | Windows.Graphics.Capture of one window to a D3D11 texture |
| `crates/encode` | NVENC through a thin FFI of our own (`nvEncodeAPI64.dll`, API 13.1 headers) |
| `crates/audio` | process-loopback capture per program, mic, timeline with gap fill and drift correction, AAC via Media Foundation |
| `crates/mux` | our own fragmented-MP4 writer, finalise to a normal MP4, crash recovery |
| `crates/league` | League client lockfile, LCU gameflow, Live Client API, the start/stop detector; Fortnite log detector and tailer |
| `crates/fnreplay` | reads a finished Fortnite `.replay` (events only) for your kills, knocks and placement |
| `crates/update` | the self-updater: release check, download, hash check, safe swap |
| `crates/core` | settings, folders and file names, disk caps, the post-game queue |
| `crates/review` | `rift-review.exe`: WebView2 window + a token-guarded HTTP API on 127.0.0.1 (`ui/API.md`); the UI is `ui/review` |

Measured on the development PC (12 logical cores, 1440p 60 fps, 4 audio tracks): about 11% of one CPU core and
170 MB of RAM while recording (the GPU does the encoding), 0.3% of one core and 20 MB between games.

## Building from source

On Windows, with [Rust](https://rustup.rs/) (stable):

```
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup target add x86_64-pc-windows-gnullvm --toolchain stable-x86_64-pc-windows-gnu
```

and [llvm-mingw](https://github.com/mstorsjo/llvm-mingw/releases) (the `ucrt-x86_64` zip) unzipped somewhere, then in
PowerShell from the repository folder:

```
$LLVM = "C:\path\to\llvm-mingw-<version>-ucrt-x86_64\bin"
$env:PATH = "$LLVM;" + $env:PATH
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER = "$LLVM\x86_64-w64-mingw32-clang.exe"
$env:CC_x86_64_pc_windows_gnullvm = "$LLVM\x86_64-w64-mingw32-clang.exe"
$env:AR_x86_64_pc_windows_gnullvm = "$LLVM\llvm-ar.exe"
cargo +stable-x86_64-pc-windows-gnu build --release --target x86_64-pc-windows-gnullvm -p rift-app -p rift-review
```

The exes land in `target\x86_64-pc-windows-gnullvm\release\`. Copy `WebView2Loader.dll` next to `rift-review.exe`
(cargo puts it under `target\x86_64-pc-windows-gnullvm\release\build\webview2-com-sys-*\out\x64\`). The `windows`
crate needs about 1.5 GB of RAM per compiler process; lower `-j` if your PC runs short. The GitHub workflow in
`.github/workflows/release.yml` does exactly this.

This toolchain (gnu + gnullvm + llvm-mingw) is the one the project is developed and tested with. The usual MSVC
toolchain probably works too (and links WebView2 statically, so no DLL), but nobody has tried it yet.

Tests: `cargo test --workspace` on Windows. The pure crates (`core`, `league`, `mux`, `review`, most of `app`) also
test on Linux. Video and track-extraction tests need `ffmpeg`/`ffprobe` on `PATH` (they are skipped without).

## Limits

- **NVIDIA only.** The encoder is NVENC. AMD (AMF) and Intel (Quick Sync) GPUs can't record yet. The encoder sits
  behind a small `Encoder` trait in `crates/encode`, so another backend means: a D3D11 texture in, H.264 access units
  with timestamps out, the same rate control knobs (constant quality, a bitrate cap, keyframe interval). The likely
  routes are AMD's AMF SDK through a similar thin FFI, Intel's oneVPL, or Media Foundation's hardware H.264 encoder
  (one API that drives all three vendors, with less control over rate control). Contributions welcome; it needs
  someone with that hardware to test it.
- **One monitor, the game window only** (League or Fortnite). It records the game window, not the desktop or the client.
- **Match ids are written as `NA1_<gameId>`** in file names whatever your region; files and review work the same, the
  prefix is just wrong outside North America (a fix is to read the platform from the client).
- **English only**, no installer, not code-signed.
- Recordings are big: about 2.3 GB for a 30-minute game at 1440p 60 fps on the default quality.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## Licence

MIT licence: see [LICENSE](LICENSE). Contributions are accepted under the same licence.

Third-party parts: `crates/encode/abi/nvEncodeAPI.h` is NVIDIA's NVENC API header (MIT-style licence in the file).
The review window's fonts are IBM Plex (SIL Open Font License, `ui/review/fonts/OFL.txt`). Rust dependencies keep
their own licences (`cargo tree` lists them).

## Legal

rift-recorder isn't endorsed by Riot Games and doesn't reflect the views or opinions of Riot Games or anyone
officially involved in producing or managing Riot Games properties. Riot Games, and all associated properties are
trademarks or registered trademarks of Riot Games, Inc.

It reads game data only from the League client and the Live Client Data API on your own PC (both run by League on
127.0.0.1), the way many League companion apps do, and does not read or change the game's memory or files.
Champion icons are loaded at run time from Riot's public Data Dragon CDN and are not included in this repository.
Use it in line with Riot's [Terms of Service](https://www.riotgames.com/en/terms-of-service).
