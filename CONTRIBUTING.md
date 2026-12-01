# Contributing

Thanks for looking. This started as one player's recorder, so the bar is: it keeps recording every game reliably on
the PCs it already works on. A change that risks a lost recording needs a test that shows it can't.

## Before you start

- **Open an issue first** for anything bigger than a small fix, so we agree on the shape before you spend the time.
- Bugs: attach the recorder log (tray menu → *Open log*, `%USERPROFILE%\.league-recorder\rift-recorder.log`) and say
  which Windows, GPU and driver. The log never contains your League password; check it for anything else you don't want
  to share before you post it.
- Wanted most: an AMD (AMF) or Intel (Quick Sync / oneVPL) encoder backend, reading the platform (`NA1`, `EUW1`, ...)
  from the client instead of assuming `NA1`, and testing on Windows 10.

## Building and testing

See *Building from source* in the README for the Windows toolchain. Then:

```
cargo test --workspace --target x86_64-pc-windows-gnullvm     # on Windows: everything
cargo test -p rift-core -p rift-league -p rift-mux -p rift-review -p rift-app   # Linux/macOS: the pure parts
```

- `crates/app/src/logic.rs` is the supervisor that decides when to record. It is pure (no Windows calls) and tested
  through a fake `Host`; any change to when a game starts, stops or is skipped needs a test there.
- `crates/league/src/replay.rs` replays a real recorder log (`fixtures/raw/recorder.log`) through the detector and
  checks every decision. Keep it passing.
- `crates/mux` tests use `ffprobe`/`ffmpeg` on `PATH` to check that what we write decodes.
- `rift-recorder.exe tray --test-root D:\some\empty\folder --simulate fixtures/sim/ranked.json --console` runs a whole
  simulated game against a test window without League: its own folders, its own hotkey (Ctrl+Shift+Alt+F3), nothing
  of a real install touched.
- `rift-recorder.exe record --testsrc --seconds 10 --out test.mp4` records a test pattern (needs an NVIDIA GPU).

### The review window's UI

`ui/review` is plain HTML/CSS/JS with no build step; `crates/review/build.rs` embeds it into `rift-review.exe`. To work
on it without Windows or League, run the mock API and open it in a browser:

```
python3 ui/review/devserver.py --video path/to/any-recording.mp4
```

The API it imitates is documented in `ui/API.md`, the settings in `ui/SETTINGS.md`.

## Pull requests

- One change per pull request, with a line on how you tested it (which tests, and for anything you can't unit-test:
  a real game, a Practice Tool game, or a simulated one).
- Match the surrounding style (long lines are fine; there is no rustfmt config yet) and add no new warnings. Keep
  comments about *why*, not *what*.
- New settings: add the key to `rift_core::settings` with a default that keeps today's behaviour, to `ui/SETTINGS.md`,
  to the settings page in `ui/review/app.js`, and to `SUPPORTED_KEYS` in `crates/app/src/live.rs` if the recorder reads
  it. Anything that talks to something outside the PC is off by default.
- Don't commit recordings, real client JSON with other players' names or ids, or screenshots of other sites. Test
  fixtures from a real client must have names, puuids and game ids replaced.
- By contributing you agree your work is licensed under the project's MIT licence.

## Code of conduct

Be decent. Disagree about code, not people.
