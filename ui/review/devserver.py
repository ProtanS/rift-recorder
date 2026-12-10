#!/usr/bin/env python3
"""Mock of rift-review.exe's HTTP server (ui/API.md) for testing the review UI's real mode on the server.

Python stdlib only. Serves, under a random token like the exe:
  /<token>/review/...          the static UI (this folder)
  /<token>/api/...             the API from fixtures/raw: the real ranked Rengar game NA1_4000001310 (match + timeline
                               cached), a Nidalee game whose match data isn't cached and the League client is "closed",
                               and a file with no sidecar whose match the client doesn't know ("not-found")
  /<token>/media/<id>          ui/demo/media/clip-1065.mp4 for every game, with HTTP Range (206, <= 8 MB pieces)
  /<token>/media/<id>/track/<n>.m4a   track n: the clip's audio extracted once with ffmpeg -c copy (if ffmpeg is on PATH)
Notes and Keep live in memory (lost when it stops). Window actions are only logged.

  python3 ui/review/devserver.py [--port 8765] [--token <32 hex>] [--empty] [--real] [--recorder idle|recording|unknown] [--video f]
                                [--rec off|idle|recording-league|recording-fortnite|finishing|notrunning|missing] [--no-fortnite-found]
/api/recorder (contract CONTRACT-fortnite-onoff.md) is mocked: the state comes from --rec, or per page from ?rec=<state> in the
page's own URL (read from the Referer header, so the UI needs no test hook; also ?fnfound=0), and follows the mock settings:
recording.enabled false = "off", the recording game switched off = "finishing" for 3 s then "idle" (as the recorder would).
/api/update (contract "Auto-update"): --upd none|ready-manual|ready-auto|restart|applied|error or ?upd= in the page URL;
POST /api/update/apply turns "ready" into "applied" 3 s later (the recorder on the new version, this window still old);
POST /api/update/relaunch is logged and makes this "window" the new version. ?upd=ready-manual also sets updates.auto false.
/api/tracks/<id>: the real app's 5 tracks (Mix, Game, Spotify, Discord, Voice + client); Spotify silent by default (his real
case), --tracks all or ?tracks=all in the page URL = all five audible (the worst case for the audio row).
/api/feedback (contract "Feedback box"): GET .../diagnostics = a mock attachment; POST answers after --fb ok|slow|fail|429
(or ?fb= in the page URL): slow = 4 s then ok, fail = {"ok":false,"error"} (502), 429 = too many reports. Reports are logged.
Two Fortnite recordings (sidecar game "fortnite", events with kills, knocks, a knocked and deaths) are in every non-empty library.
Clips (contract CONTRACT-clips.md): GET /api/clip/<id>/estimate (bytes ~ length x 1.25 MB/s + 20 KB/s per audio track), POST
/api/clip/<id> (adds to an in-memory Clips list; the file is the demo clip), GET /api/clips, GET /media/clip/<name>, POST
/api/clips/<name>/copy|reveal (logged), DELETE /api/clips/<name>. --clips N seeds N mock clips; ?clip=slow|busy|fail|old in the
page URL: slow = the cut takes 2.5 s, busy = 409, fail = 500 with an io error, old = every clip route 404 (an exe without clips).
--real adds Jason's 9 real games of 2026-12-01/02 (fixtures/raw/wave3: ranked solo 420 x3, flex 440 x3, ARAM Mayhem 2400 x3;
player names scrubbed) and two MOCK stat-less files: a flex game whose sidecar has the recorder's queue field (client closed)
and a Practice Tool clip (sidecar queue 3140), so the library's queue/mode separation can be judged with real numbers.
--video serves another file as every recording (the clip is 25 s, so seeks past 0:25 clamp to its end; a full-length
stand-in, e.g. a VP9 .webm that headless Chromium can decode, lets the cursor go anywhere).
Prints the URL to open. Bound to 127.0.0.1 only.
"""
import argparse, json, os, re, secrets, shutil, subprocess, sys, tempfile, threading, time, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit

HERE = os.path.dirname(os.path.abspath(__file__))
UI = os.path.dirname(HERE)
RAW = os.path.join(UI, "..", "fixtures", "raw")
CLIP = os.path.join(UI, "demo", "media", "clip-1065.mp4")
PIECE = 8 * 1024 * 1024
TYPES = {".html": "text/html; charset=utf-8", ".css": "text/css; charset=utf-8", ".js": "text/javascript; charset=utf-8",
         ".woff2": "font/woff2", ".png": "image/png", ".jpg": "image/jpeg", ".svg": "image/svg+xml", ".json": "application/json",
         ".txt": "text/plain; charset=utf-8", ".md": "text/plain; charset=utf-8"}


def load(name):
    with open(os.path.join(RAW, name), encoding="utf-8") as f:
        return json.load(f)


def iso(t=None):
    return time.strftime("%Y-%m-%dT%H:%M:%S", time.localtime(t or time.time()))


class Store:
    """The fake G:\\LeagueReview + state folder."""

    def __init__(self, empty):
        self.lock = threading.Lock()
        self.games = {}     # id -> {"entry": library entry, "game", "timeline", "me", "lcu"}
        self.notes = {}     # id -> [note]
        self.clips = []     # the Clips folder, newest first: clip objects (+ "_side": the sidecar the exe would write)
        if empty:
            return
        g = load("lcu-games-4000001310-ranked.json")
        t = load("lcu-game-timelines-4000001310-ranked.json")
        sc = load("sidecar-NA1_4000001310.json")
        sc["marks"] = [{"t": 491.0, "game_s": 491.0}, {"t": 904.0, "game_s": 904.0}]  # MOCK old F3 marks: the UI must ignore them (marks removed 2026-12-09)
        me = next(p for p in g["participants"] if p["participantId"] == 2)
        opp = next(p for p in g["participants"] if p["teamId"] != me["teamId"] and 11 in (p["spell1Id"], p["spell2Id"]))
        s = me["stats"]
        clip = os.path.getsize(CLIP)
        self.games["NA1_4000001310"] = {
            "entry": {"id": "NA1_4000001310", "matchId": "NA1_4000001310", "path": "Rengar/" + sc["original"], "folder": "Rengar",
                      "kept": False, "sizeBytes": clip, "modified": "2026-11-26T21:46:10", "sidecar": sc,
                      "match": {"queueId": g["queueId"], "gameDuration": g["gameDuration"], "gameCreation": g["gameCreation"],
                                "win": bool(s["win"]), "championId": me["championId"], "k": s["kills"], "d": s["deaths"], "a": s["assists"],
                                "cs": s["totalMinionsKilled"] + s["neutralMinionsKilled"], "opponentChampionId": opp["championId"]}},
            "game": g, "timeline": t, "me": {"puuid": "mock-puuid", "participantId": 2}, "lcu": "ok"}
        self.notes["NA1_4000001310"] = [
            {"id": "n1", "t": 310.0, "text": "Walked into river with no vision, Amumu was waiting", "created": iso()},
            {"id": "n2", "t": 1079.0, "text": "Good: waited for Amumu's Q before jumping", "created": iso()}]
        nid = "NA1_5689000001"   # match data not cached, client closed
        self.games[nid] = {
            "entry": {"id": nid, "matchId": nid, "path": "Unranked/2026-11-29 20-05 Nidalee (NA1_5689000001).mp4", "folder": "Unranked",
                      "kept": False, "sizeBytes": clip, "modified": "2026-11-29T20:31:02",
                      "sidecar": {"match_id": nid, "champion": "Nidalee", "recorded": "2026-11-29 20-05", "duration_s": 1493,
                                  "loading_trimmed": True, "original": "2026-11-29 20-05 Nidalee (NA1_5689000001).mp4",
                                  "marks": [{"t": 612.0, "game_s": 612.0}]},
                      "match": None},
            "game": None, "timeline": None, "me": None, "lcu": "client-closed"}
        oid = "2026-11-28 19-40 Kha'Zix (NA1_5600000001)"   # no sidecar, unknown to the client
        self.games[oid] = {
            "entry": {"id": oid, "matchId": "NA1_5600000001", "path": "2026-11-28 19-40 Kha'Zix (NA1_5600000001).mp4", "folder": "",
                      "kept": False, "sizeBytes": clip, "modified": "2026-11-28T20:12:40", "sidecar": None, "match": None},
            "game": None, "timeline": None, "me": None, "lcu": "not-found"}
        self.busy = set()       # ids that answer 409 to keep (add one with --busy)
        # MOCK Fortnite recordings (contract 2026-12-08): no match data; events = deaths from the log, kills / knocks from the replay
        # (t, kind, weapon, credited): exactly one event per elim the game counts has credited true; "fortnite" = the game's own numbers
        for when, dur, marks, events, summary in [
                ("2026-12-07 21-05", 1412, [300.5], [(212.0, "knock", "Striker Pump Shotgun", None), (213.4, "kill", "Striker Pump Shotgun", True),
                                                    (655.8, "knock", "Hammer Assault Rifle", True), (660.2, "kill", "Hammer Assault Rifle", False),
                                                    (902.1, "knocked", None, None), (1388.2, "death", None, None),
                                                    (1101.0, "kill", "Hammer Assault Rifle", True), (1150.6, "kill", None, False)], {"elims": 3, "placement": 4}),
                ("2026-12-07 20-31", 645, [], [(212.4, "death", None, None), (598.0, "death", None, None)], None)]:   # no replay data
            fid = f"{when} Fortnite"
            name = fid + ".mp4"
            self.games[fid] = {
                "entry": {"id": fid, "matchId": None, "path": "Fortnite/" + name, "folder": "Fortnite", "kept": False, "sizeBytes": clip,
                          "modified": when[:10] + "T" + when[11:].replace("-", ":") + ":00", "game": "fortnite",
                          "sidecar": {"match_id": "", "champion": "Fortnite", "recorded": when, "duration_s": dur, "loading_trimmed": False,
                                      "queue": 0, "game": "fortnite", "original": name, "marks": [{"t": m, "game_s": m} for m in marks],
                                      "events": sorted([dict({"t": t, "kind": k}, **({"weapon": w} if w else {}), **({"credited": c} if c is not None else {}))
                                                        for t, k, w, c in events], key=lambda x: x["t"]),
                                      **({"fortnite": summary} if summary else {})},
                          "match": None},
                "game": None, "timeline": None, "me": None, "lcu": "not-found"}

    def add_real(self):
        """--real: the 9 real cached games (fixtures/raw/wave3) + two MOCK stat-less files that carry a sidecar queue."""
        d = os.path.join(RAW, "wave3")
        clip = os.path.getsize(CLIP)
        for f in sorted(os.listdir(d)):
            if not f.endswith(".lib.json"):
                continue
            mid = f[:-len(".lib.json")]
            lib = load(os.path.join("wave3", f))
            g, t = load(os.path.join("wave3", mid + ".game.json")), load(os.path.join("wave3", mid + ".timeline.json"))
            me, sc = lib["me"], lib["sidecar"]
            pid = me["participantId"] if me else lib.get("summaryParticipant")
            p = next(x for x in g["participants"] if x["participantId"] == pid)
            s = p["stats"]
            opp = next((x for x in g["participants"] if x["teamId"] != p["teamId"] and 11 in (x["spell1Id"], x["spell2Id"])), None) \
                or next(x for x in g["participants"] if x["teamId"] != p["teamId"])
            created = g["gameCreation"] / 1000
            champ = (sc or {}).get("champion") or {"NA1_5690191926": "Sylas"}.get(mid, "Unknown")
            name = (sc or {}).get("original") or time.strftime("%Y-%m-%d %H-%M ", time.localtime(created)) + f"{champ} ({mid}).mp4"
            folder = champ if g["queueId"] in (420, 440) else "Unranked"
            self.games[mid] = {
                "entry": {"id": mid, "matchId": mid, "path": folder + "/" + name, "folder": folder, "kept": False, "sizeBytes": clip,
                          "modified": iso(created + g["gameDuration"] + 60), "sidecar": sc,
                          "match": {"queueId": g["queueId"], "gameDuration": g["gameDuration"], "gameCreation": g["gameCreation"],
                                    "win": bool(s["win"]), "championId": p["championId"], "k": s["kills"], "d": s["deaths"], "a": s["assists"],
                                    "cs": s["totalMinionsKilled"] + s["neutralMinionsKilled"], "opponentChampionId": opp["championId"]}},
                "game": g, "timeline": t, "me": me, "lcu": "ok"}
        for mid, champ, q, when, dur, folder in [("NA1_5690900001", "Elise", 440, "2026-12-02 23-20", 1712, "Elise"),         # MOCK
                                                ("NA1_5690900002", "Nidalee", 3140, "2026-12-02 23-58", 412, "Unranked")]:    # MOCK
            name = f"{when} {champ} ({mid}).mp4"
            self.games[mid] = {
                "entry": {"id": mid, "matchId": mid, "path": folder + "/" + name, "folder": folder, "kept": False, "sizeBytes": clip,
                          "modified": when[:10] + "T" + when[11:].replace("-", ":") + ":30",
                          "sidecar": {"match_id": mid, "champion": champ, "recorded": when, "duration_s": dur, "loading_trimmed": True,
                                      "queue": q, "original": name, "marks": []},
                          "match": None},
                "game": None, "timeline": None, "me": None, "lcu": "client-closed"}

    def library(self):
        games = sorted((g["entry"] for g in self.games.values()), key=lambda e: e["modified"], reverse=True)
        return {"home": "C:\\Users\\player\\Videos\\Rift Recorder", "games": games, "disk": {"usedBytes": 143_600_000_000, "freeBytes": 300_000_000_000, "capBytes": 200_000_000_000}}


class Handler(BaseHTTPRequestHandler):
    server_version = "rift-review-devserver"
    protocol_version = "HTTP/1.1"

    # ---------- plumbing ----------
    def log_message(self, fmt, *args):
        sys.stderr.write("%s %s\n" % (time.strftime("%H:%M:%S"), fmt % args))

    def send_json(self, obj, status=200):
        body = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def error(self, status, msg):
        self.send_json({"error": msg}, status)

    def body(self):
        n = int(self.headers.get("Content-Length") or 0)
        if not n:
            return {}
        try:
            return json.loads(self.rfile.read(n).decode("utf-8"))
        except ValueError:
            return None

    def send_file(self, path, ctype):
        size = os.path.getsize(path)
        rng = self.headers.get("Range")
        start, end, status = 0, size - 1, 200
        if rng:
            m = re.fullmatch(r"bytes=(\d*)-(\d*)", rng.strip())
            if not m or (not m.group(1) and not m.group(2)):
                self.send_response(416); self.send_header("Content-Range", f"bytes */{size}"); self.send_header("Content-Length", "0"); self.end_headers(); return
            if m.group(1):
                start = int(m.group(1))
                end = min(int(m.group(2)), size - 1) if m.group(2) else min(size - 1, start + PIECE - 1)  # open-ended: <= 8 MB
            else:
                start = max(0, size - int(m.group(2)))
            if start >= size or start > end:
                self.send_response(416); self.send_header("Content-Range", f"bytes */{size}"); self.send_header("Content-Length", "0"); self.end_headers(); return
            status = 206
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Length", str(end - start + 1))
        if status == 206:
            self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.end_headers()
        if self.command == "HEAD":
            return
        with open(path, "rb") as f:                  # streamed in 64 KB chunks, never the whole file
            f.seek(start)
            left = end - start + 1
            try:
                while left > 0:
                    chunk = f.read(min(65536, left))
                    if not chunk:
                        break
                    self.wfile.write(chunk)
                    left -= len(chunk)
            except (BrokenPipeError, ConnectionResetError):
                pass

    # ---------- routing ----------
    def route(self):
        parts = urlsplit(self.path)
        path = unquote(parts.path)
        pre = "/" + TOKEN + "/"
        if not path.startswith(pre):
            return self.error(404, "not found")
        rest = path[len(pre):]
        if rest.startswith("review/"):
            return self.static(rest[len("review/"):])
        if rest.startswith("media/"):
            return self.media(rest[len("media/"):])
        if rest.startswith("api/"):
            return self.api(rest[len("api/"):])
        return self.error(404, "not found")

    def static(self, rel):
        rel = rel or "index.html"
        full = os.path.realpath(os.path.join(HERE, rel))
        if not full.startswith(HERE + os.sep) or not os.path.isfile(full) or "/shots/" in full or full.endswith(".py"):
            return self.error(404, "not found")
        self.send_file(full, TYPES.get(os.path.splitext(full)[1], "application/octet-stream"))

    def media(self, rest):
        if rest.startswith("clip/"):
            name = rest[len("clip/"):]
            if not clip_name_ok(name):
                return self.error(400, "not a clip file name")
            with STORE.lock:
                ok = any(c["name"] == name for c in STORE.clips)
            return self.send_file(CLIP, "video/mp4") if ok else self.error(404, "no such clip")
        m = re.fullmatch(r"(.+)/track/(\d+)\.m4a", rest)
        gid = m.group(1) if m else rest
        if gid not in STORE.games:
            return self.error(404, "no such game")
        if not m:
            return self.send_file(VIDEO, "video/webm" if VIDEO.endswith(".webm") else "video/mp4")
        n = int(m.group(2))
        if n < 2 or n > 4:
            return self.error(404, "track 1 (Mix) is the video's own audio; tracks are 2-4")
        out = track_file(n)
        if not out:
            return self.error(500, "ffmpeg not found")
        self.send_file(out, "audio/mp4")

    def api(self, rest):
        verb = self.command
        seg = [s for s in rest.split("/") if s != ""]
        with STORE.lock:
            if seg == ["library"] and verb == "GET":
                return self.send_json(STORE.library())
            if seg == ["update"] and verb == "GET":
                return self.send_json(update_reply(self.headers.get("Referer") or ""))
            if seg == ["update", "apply"] and verb == "POST":
                UPD["applyAt"] = time.time() + 3
                return self.send_json({"ok": True})
            if seg == ["update", "relaunch"] and verb == "POST":
                WINDOW_LOG.append("update/relaunch"); UPD["review"] = UPD["current"]
                return self.send_json({"ok": True})
            if seg == ["feedback", "diagnostics"] and verb == "GET":
                return self.send_json({"text": MOCK_DIAG, "bytes": len(MOCK_DIAG.encode())})
            if seg == ["feedback"] and verb == "POST":
                return self.feedback(self.headers.get("Referer") or "")
            if seg == ["recorder"] and verb == "GET":
                return self.send_json(recorder_reply(self.headers.get("Referer") or ""))
            if seg == ["status"] and verb == "GET":
                return self.send_json({"recorder": ARGS.recorder, "version": "devserver"})
            if seg == ["settings"] and verb == "GET":
                return self.send_json(settings_reply())
            if seg == ["settings"] and verb == "PUT":
                b = self.body()
                if not isinstance(b, dict):
                    return self.error(400, "body must be the full settings object")
                bad = validate_settings(b)
                if bad:
                    return self.send_json({"error": bad[1], "field": bad[0]}, 400)
                global SETTINGS
                SETTINGS = fill(b, DEFAULT_SETTINGS)    # unknown keys are kept
                return self.send_json(settings_reply())
            if seg[:1] == ["window"] and verb == "POST":
                ok = (len(seg) == 2 and seg[1] in ("minimize", "maximize", "restore", "close", "drag", "show", "fullscreen", "unfullscreen")) or \
                     (len(seg) == 3 and seg[1] == "resize" and seg[2] in ("n", "s", "e", "w", "ne", "nw", "se", "sw"))
                if not ok:
                    return self.error(400, "unknown window action")
                WINDOW_LOG.append("/".join(seg[1:]))
                return self.send_json({"ok": True})
            if len(seg) >= 2 and seg[0] in ("game", "notes", "keep", "tracks"):
                gid = seg[1]
                g = STORE.games.get(gid)
                if not g:
                    return self.error(404, "no such game")
                if seg[0] == "game" and verb == "GET":
                    return self.send_json({"library": g["entry"], "game": g["game"], "timeline": g["timeline"], "me": g["me"],
                                           "notes": STORE.notes.get(gid, []), "lcu": g["lcu"]})
                if seg[0] == "tracks" and verb == "GET":
                    return self.send_json(tracks_reply(self.headers.get("Referer") or ""))
                if seg[0] == "keep" and verb == "POST":
                    b = self.body()
                    if not isinstance(b, dict) or not isinstance(b.get("kept"), bool):
                        return self.error(400, "body must be {\"kept\": true|false}")
                    if gid in STORE.busy:
                        return self.error(409, "the file is being written")
                    e = g["entry"]
                    name = e["path"].split("/")[-1]
                    champ = (e["sidecar"] or {}).get("champion")
                    e["kept"] = b["kept"]
                    e["folder"] = "Kept" if b["kept"] else (champ if champ and e["folder"] != "Unranked" else "Unranked")
                    e["path"] = e["folder"] + "/" + name
                    return self.send_json(e)
                if seg[0] == "notes":
                    notes = STORE.notes.setdefault(gid, [])
                    if len(seg) == 2 and verb == "GET":
                        return self.send_json(notes)
                    if len(seg) == 2 and verb == "POST":
                        b = self.body()
                        if not isinstance(b, dict) or not isinstance(b.get("text"), str) or not isinstance(b.get("t"), (int, float)):
                            return self.error(400, "body must be {\"t\": seconds, \"text\": \"...\"}")
                        n = {"id": uuid.uuid4().hex[:12], "t": float(b["t"]), "text": b["text"], "created": iso()}
                        notes.append(n)
                        return self.send_json(n)
                    if len(seg) == 3:
                        n = next((x for x in notes if x["id"] == seg[2]), None)
                        if not n:
                            return self.error(404, "no such note")
                        if verb == "PUT":
                            b = self.body()
                            if not isinstance(b, dict) or not isinstance(b.get("text"), str):
                                return self.error(400, "body must be {\"text\": \"...\"}")
                            n["text"] = b["text"]
                            return self.send_json(n)
                        if verb == "DELETE":
                            notes.remove(n)
                            return self.send_json({"ok": True})
            if seg == ["_window-log"] and verb == "GET":   # devserver only: lets a test check the title-bar buttons
                return self.send_json(WINDOW_LOG)
            if seg == ["_clip-log"] and verb == "GET":     # devserver only: copy / reveal / delete calls, for the tests
                return self.send_json(CLIP_LOG)
            if seg[:1] in (["clip"], ["clips"]):
                return self.clip_api(seg, verb)
        return self.error(404 if verb == "GET" else 405, "no such endpoint")

    def clip_mode(self):
        from urllib.parse import parse_qs
        return (parse_qs(urlsplit(self.headers.get("Referer") or "").query).get("clip") or [ARGS.clip])[0]

    def clip_api(self, seg, verb):
        """The clip routes of CONTRACT-clips.md (called with STORE.lock held)."""
        from urllib.parse import parse_qs
        mode = self.clip_mode()
        if mode == "old":
            return self.error(404, "no such endpoint")
        if seg[0] == "clip" and len(seg) in (2, 3):
            g = STORE.games.get(seg[1])
            if not g:
                return self.error(404, "no such game")
            if len(seg) == 3 and seg[2] == "estimate" and verb == "GET":
                q = parse_qs(urlsplit(self.path).query)
                try:
                    a, b, audio = float(q["start"][0]), float(q["end"][0]), q.get("audio", ["mix"])[0]
                except (KeyError, ValueError):
                    return self.error(400, "start and end must be seconds")
                bad = clip_range_error(g, a, b)
                if bad:
                    return self.error(400, bad)
                return self.send_json({"bytes": clip_bytes(a, b, audio), "videoStart": float(int(a))})
            if len(seg) == 2 and verb == "POST":
                body = self.body()
                if not isinstance(body, dict) or not all(isinstance(body.get(k), (int, float)) for k in ("start", "end")):
                    return self.error(400, "body must be {\"start\": s, \"end\": s, \"audio\", \"title\"}")
                a, b, audio, title = float(body["start"]), float(body["end"]), body.get("audio", "mix"), str(body.get("title") or "")
                if not (audio in ("mix", "all") or (isinstance(audio, int) and 1 <= audio <= 5)):
                    return self.error(400, "audio must be mix, all or a track number")
                bad = clip_range_error(g, a, b)
                if bad:
                    return self.error(400, bad)
                if mode == "busy":
                    return self.error(409, "a clip is already being cut")
                if mode in ("slow", "fail"):
                    STORE.lock.release()
                    try:
                        time.sleep(2.5 if mode == "slow" else 0.8)
                    finally:
                        STORE.lock.acquire()
                if mode == "fail":
                    return self.error(500, "Access is denied. (os error 5)")
                c = make_clip(g, a, b, audio, title)
                STORE.clips.insert(0, c)
                sys.stderr.write("clip saved: %s\n" % c["name"])
                return self.send_json({"ok": True, "clip": public_clip(c)})
            return self.error(405, "no such endpoint")
        if seg == ["clips"] and verb == "GET":
            return self.send_json([public_clip(c) for c in STORE.clips])
        if seg[0] == "clips" and len(seg) in (2, 3):
            name = seg[1]
            if not clip_name_ok(name):
                return self.error(400, "not a clip file name")
            c = next((x for x in STORE.clips if x["name"] == name), None)
            if not c:
                return self.error(404, "no such clip")
            if len(seg) == 3 and seg[2] in ("copy", "reveal") and verb == "POST":
                CLIP_LOG.append(seg[2] + " " + name); sys.stderr.write("clip %s: %s\n" % (seg[2], name))
                return self.send_json({"ok": True})
            if len(seg) == 2 and verb == "DELETE":
                STORE.clips.remove(c); CLIP_LOG.append("delete " + name); sys.stderr.write("clip deleted: %s\n" % name)
                return self.send_json({"ok": True})
        return self.error(404 if verb == "GET" else 405, "no such endpoint")

    def feedback(self, referer):
        from urllib.parse import parse_qs
        b = self.body()
        if not isinstance(b, dict) or b.get("kind") not in ("bug", "suggestion") or not isinstance(b.get("text"), str) or not b["text"].strip() \
                or len(b["text"]) > 4000 or len(str(b.get("name") or "")) > 80 or not isinstance(b.get("diagnostics"), bool):
            return self.send_json({"ok": False, "error": "bad report"}, 400)
        mode = (parse_qs(urlsplit(referer).query).get("fb") or [ARGS.fb])[0]
        FEEDBACK_LOG.append(b)
        sys.stderr.write("feedback (%s): %s\n" % (mode, json.dumps(b)[:200]))
        if mode == "slow":
            STORE.lock.release()
            try:
                time.sleep(4)
            finally:
                STORE.lock.acquire()
        if mode == "fail":
            return self.send_json({"ok": False, "error": "the feedback server didn't answer in 15 s. Check your internet connection."}, 502)
        if mode == "429":
            return self.send_json({"ok": False, "error": "too many reports from this PC in the last hour. Try again later."}, 429)
        return self.send_json({"ok": True})

    do_GET = do_HEAD = do_POST = do_PUT = do_DELETE = lambda self: self.route()


DEFAULT_SETTINGS = {
    "v": 1,
    "recording": {"home": "", "leagueFolder": "", "championCapGB": 200, "unrankedKeep": 3, "enabled": True,
                  "games": {"league": True, "fortnite": True}, "fortniteCapGB": 100,
                  "recordQueues": {"rankedSolo": True, "rankedFlex": True, "normal": True, "aram": True, "arena": True, "other": True},
                  "trimLoadingScreen": True},
    "video": {"cq": 22, "maxMbps": 12, "fps": 60, "keyframeSeconds": 1,
              "dynamic": {"enabled": True, "steps": ["preset", "framerate"], "triggerSeconds": 3, "recoverSeconds": 30,
                          "fastPreset": "p2", "lowHeight": 1080, "lowFps": 30}},
    "audio": {"spotifyExe": "Spotify.exe", "discordExe": "Discord.exe", "micInMix": True},
    "integrations": {"fpsLog": False, "alertCommand": ""},
    "updates": {"auto": True},
    "review": {"leadDeath": 8, "leadKill": 5, "leadNote": 3, "leadMark": 10, "defaultAudio": "Mix", "defaultSpeed": 1,
               "timelineInFullscreen": False, "openOn": "library"},
}
SETTINGS = json.loads(json.dumps(DEFAULT_SETTINGS))   # the fake settings.json, in memory
# keys the fake "installed recorder" honours (the rest get the "recorder update needed" tag)
RECORDER_READS = ["recording.enabled", "recording.games", "recording.fortniteCapGB", "recording.home", "recording.championCapGB", "recording.unrankedKeep", "recording.recordQueues",
                  "recording.trimLoadingScreen", "video.cq", "video.maxMbps", "video.fps",
                  "audio.micInMix", "video.dynamic.enabled", "video.dynamic.steps", "video.dynamic.triggerSeconds", "video.dynamic.recoverSeconds",
                  "video.dynamic.fastPreset", "video.dynamic.lowHeight", "video.dynamic.lowFps"]   # not listed: keyframeSeconds, the two exe names, alertCommand, fpsLog
RANGES = {"recording.championCapGB": (20, 4000), "recording.fortniteCapGB": (10, 4000), "recording.unrankedKeep": (0, 50), "video.cq": (15, 35), "video.maxMbps": (4, 60),
          "video.keyframeSeconds": (1, 4), "video.dynamic.triggerSeconds": (1, 30), "video.dynamic.recoverSeconds": (5, 600),
          "video.dynamic.lowHeight": (720, 1440), "video.dynamic.lowFps": (20, 60), "review.leadDeath": (0, 30), "review.leadKill": (0, 30), "review.leadNote": (0, 30), "review.leadMark": (0, 30)}


def fill(dst, src):
    for k, v in src.items():
        if k not in dst:
            dst[k] = json.loads(json.dumps(v))
        elif isinstance(v, dict) and isinstance(dst[k], dict):
            fill(dst[k], v)
    return dst


def validate_settings(b):
    """(field, message) of the first problem, else None. Mirrors rift_core::settings::validate (ui/SETTINGS.md)."""
    def get(k):
        a = b
        for x in k.split("."):
            a = a.get(x) if isinstance(a, dict) else None
        return a
    for k, (lo, hi) in RANGES.items():
        v = get(k)
        if isinstance(v, bool) or not isinstance(v, (int, float)):
            return k, "must be a number"
        if not lo <= v <= hi:
            return k, f"must be between {lo} and {hi}"
    home = get("recording.home")
    if not isinstance(home, str) or (home.strip() and (not re.match(r"^[A-Za-z]:\\", home) or "missing" in home.lower())):   # mock rule: "missing" = not on disk; empty = default
        return "recording.home", "folder does not exist"
    q = get("recording.recordQueues")
    if not isinstance(q, dict) or not all(isinstance(q.get(n), bool) for n in DEFAULT_SETTINGS["recording"]["recordQueues"]):
        return "recording.recordQueues", "must be on/off for every queue"
    st = get("video.dynamic.steps")
    if not isinstance(st, list) or any(x not in ("preset", "resolution", "framerate") for x in st):
        return "video.dynamic.steps", "must be a list of preset, resolution, framerate"
    if get("video.dynamic.fastPreset") not in ("p1", "p2", "p3", "p4"):
        return "video.dynamic.fastPreset", "must be one of: p1, p2, p3, p4"
    if get("video.fps") not in (30, 60):
        return "video.fps", "must be 30 or 60"
    for k in ("audio.spotifyExe", "audio.discordExe"):
        if not isinstance(get(k), str) or not get(k).strip():
            return k, "can't be empty"
    for k in ("recording.enabled", "recording.games.league", "recording.games.fortnite", "recording.trimLoadingScreen", "audio.micInMix", "video.dynamic.enabled", "review.timelineInFullscreen", "updates.auto"):   # discordAlerts retired (fpsLog / alertCommand since public-prep)
        if not isinstance(get(k), bool):
            return k, "must be on or off"
    if get("review.defaultAudio") not in ("Mix", "Game", "Game+Discord", "Game+Spotify", "Game+Spotify+Discord"):
        return "review.defaultAudio", "not a known audio choice"
    if get("review.defaultSpeed") not in (0.25, 0.5, 1, 1.5, 2):
        return "review.defaultSpeed", "must be 0.25, 0.5, 1, 1.5 or 2"
    if get("review.openOn") not in ("library", "lastGame"):
        return "review.openOn", "must be library or lastGame"
    return None


def settings_reply():
    return {"settings": SETTINGS, "defaults": DEFAULT_SETTINGS, "path": "C:\\Users\\player\\.rift-recorder\\settings.json", "recorderReads": RECORDER_READS}


REC = {"base": "idle", "since": time.time() - 872, "stopped": {}}   # stopped: game -> when it was switched off mid-recording


def tracks_reply(referer):
    """GET /api/tracks/<id>: the real app's five tracks (crates/review/src/tracks.rs NAMES). Default = Jason's real case:
    Spotify silent (no music played), the other four audible. --tracks all or ?tracks=all in the page URL = all five
    audible (the widest audio row, the worst case for the transport)."""
    from urllib.parse import parse_qs
    mode = (parse_qs(urlsplit(referer).query).get("tracks") or [ARGS.tracks])[0]
    names = ["Mix", "Game", "Spotify", "Discord", "Voice + client"]
    return [{"n": i + 1, "name": n, "silent": mode != "all" and n == "Spotify"} for i, n in enumerate(names)]


def recorder_reply(referer):
    """GET /api/recorder: the status file's JSON + running (contract). ?rec= / ?fnfound= in the page URL override --rec."""
    from urllib.parse import parse_qs
    q = parse_qs(urlsplit(referer).query)
    base = (q.get("rec") or [ARGS.rec])[0]
    found = (q.get("fnfound") or ["0" if ARGS.no_fortnite_found else "1"])[0] != "0"
    if base == "missing":
        return {"running": False}
    if base != REC["base"]:
        REC.update(base=base, since=time.time() - (872 if base.startswith("recording") else 4), stopped={})
    r = SETTINGS.get("recording", {})
    enabled, games = bool(r.get("enabled", True)), dict(r.get("games") or {"league": True, "fortnite": True})
    state, game, since = base, None, REC["since"]
    if base.startswith("recording-"):
        state, game = "recording", base.split("-", 1)[1]
        if not enabled or not games.get(game, True):      # switched off mid-game: stop and save (finishing), then idle
            t = REC["stopped"].setdefault(game, time.time())
            state, since = ("finishing", t) if time.time() - t < 3 else ("idle", t + 3)
        else:
            REC["stopped"].pop(game, None)
    if base == "finishing":
        game = "league"
    if not enabled and state in ("idle", "recording", "finishing") and state != "finishing":
        state, game = "off", None
    running = base != "notrunning"
    return {"v": 1, "pid": 4242, "updated": int(time.time() * 1000) - (400_000 if not running else 300), "state": state,
            "game": game if state in ("recording", "finishing") else None, "since": int(since * 1000), "enabled": enabled,
            "games": {"league": bool(games.get("league", True)), "fortnite": bool(games.get("fortnite", True))},
            "fortniteFound": found, "running": running}


NOTES = ("## Recorder on/off\nA **Recorder** menu in the title bar: switch recording off, or just League or just Fortnite.\n\n"
         "## Fortnite\n- Records each match, four audio tracks\n- Elims, knocks and deaths on the timeline (`D` = next death)\n\n"
         "<img src=x onerror=alert(1)> [Release page](https://github.com/ProtanS/rift-recorder/releases)")
UPD = {"base": None, "current": "0.2.0", "review": "0.2.0", "applyAt": None, "appliedAt": None}
FEEDBACK_LOG = []
MOCK_DIAG = ("rift-recorder diagnostics (MOCK)\nrecorder 0.2.0 · review 0.2.0 · Windows 11 build 26100 · NVIDIA GeForce RTX 4070\n\n"
             "settings.json\n{\"recording\": {\"enabled\": true}, \"integrations\": {\"alertCommand\": \"\"}}\n\n"
             "recorder.log (last 300 lines)\n21:58:03 recording started: %USERPROFILE%\\Videos\\Rift Recorder\\.recording\\x.mp4\n"
             "review.log (last 100 lines)\n22:30:11 opened as <user>")


def update_reply(referer):
    """GET /api/update: update.json + reviewVersion (contract "Auto-update")."""
    from urllib.parse import parse_qs
    base = (parse_qs(urlsplit(referer).query).get("upd") or [ARGS.upd])[0]
    if base != UPD["base"]:
        UPD.update(base=base, current="0.3.0" if base in ("restart", "applied") else "0.2.0", review="0.3.0" if base == "applied" else "0.2.0",
                   applyAt=None, appliedAt=int(time.time() * 1000) - 60000 if base in ("restart", "applied") else None)
        if base == "ready-manual":
            SETTINGS.setdefault("updates", {})["auto"] = False
    if UPD["applyAt"] and time.time() >= UPD["applyAt"]:
        UPD.update(applyAt=None, current="0.3.0", appliedAt=int(time.time() * 1000))
    state = "none"
    if UPD["appliedAt"]:
        state = "applied"
    elif base in ("ready-manual", "ready-auto"):
        state = "ready"
    elif base == "error":
        state = "error"
    return {"v": 1, "current": UPD["current"], "latest": "0.3.0" if state in ("ready", "applied") else None, "state": state,
            "notes": NOTES if state in ("ready", "applied") else "", "lastCheck": int(time.time() * 1000) - 3 * 3600_000,
            "error": "GitHub didn't answer (timed out after 15 s)" if state == "error" else None,
            "appliedFrom": "0.2.0" if UPD["appliedAt"] else None, "appliedAt": UPD["appliedAt"], "reviewVersion": UPD["review"]}


CLIP_LOG = []


def game_length(g):
    e = g["entry"]
    return float((e.get("sidecar") or {}).get("duration_s") or (e.get("match") or {}).get("gameDuration") or 1800)


def clip_range_error(g, a, b):
    if not (b > a):
        return "the end must be after the start"
    if b - a < 1 or b - a > 600:
        return "a clip is 1 second to 10 minutes long"
    if a < 0 or b > game_length(g) + 0.5:
        return "the clip must be inside the recording"
    return None


def clip_bytes(a, b, audio):
    tracks = 3 if audio == "all" else 1        # the mock's non-silent tracks: Mix, Game, Discord
    return int((b - a) * (1_250_000 + 20_000 * tracks) + 48_000)


def clip_name_ok(name):
    return bool(name) and name.lower().endswith(".mp4") and "/" not in name and "\\" not in name and ".." not in name and name.strip() == name


def make_clip(g, a, b, audio, title):
    """The exe's naming rule: '<YYYY-MM-DD HH-MM> <Champion|Fortnite> <name>.mp4', invalid characters removed, max 80,
    empty = 'clip m-ss'; an existing name gets ' (2)', ' (3)' ..."""
    e = g["entry"]; sc = e.get("sidecar") or {}
    fort = e.get("game") == "fortnite" or sc.get("game") == "fortnite"
    champ = "Fortnite" if fort else (sc.get("champion") or "League")
    when = sc.get("recorded") or e["modified"][:16].replace("T", " ").replace(":", "-")
    clean = re.sub(r'[<>:"/\\|?*\x00-\x1f]', "", title).strip()[:80].strip() or "clip %d-%02d" % (int(a) // 60, int(a) % 60)
    stem = f"{when} {champ} {clean}"
    names = {c["name"] for c in STORE.clips}
    name, n = stem + ".mp4", 2
    while name in names:
        name, n = f"{stem} ({n}).mp4", n + 1
    return {"name": name, "title": title.strip() or clean, "bytes": clip_bytes(a, b, audio), "seconds": round(b - a, 3), "created": int(time.time()),
            "source": e["id"], "game": "fortnite" if fort else "league", "champion": champ,
            "_side": {"source": e["id"], "sourceFile": e["path"], "start": a, "end": b, "audio": audio, "created": int(time.time()), "title": title}}


def public_clip(c):
    return {k: v for k, v in c.items() if not k.startswith("_")}


def seed_clips(n):
    """--clips N: mock clips over the library's games, newest first (sizes from the estimate rule; one fits in 10 MB)."""
    picks = [("NA1_4000001310", 1069.0, 1094.0, "Triple kill 17m59"), ("NA1_4000001310", 1442.0, 1448.8, "Kill on Amumu 24m02"),
             ("2026-12-07 21-05 Fortnite", 1095.0, 1113.0, "2 elims 18m21"), ("NA1_5689000001", 600.0, 620.0, "Baron steal 10m00"),
             ("NA1_4000001310", 300.0, 329.9, "Outplay in river 5m00"), ("2026-12-07 20-31 Fortnite", 200.0, 216.0, "Death 3m32"),
             ("NA1_4000001310", 880.0, 900.0, "")]
    now = int(time.time())
    for i, (gid, a, b, title) in enumerate(picks[:n]):
        g = STORE.games.get(gid)
        if not g:
            continue
        c = make_clip(g, a, b, "mix", title)
        c["created"] = c["_side"]["created"] = now - 3600 * (i * 9 + 1)
        STORE.clips.append(c)


TRACKS = {}
TRACK_DIR = tempfile.mkdtemp(prefix="rift-review-tracks-")


def track_file(n):
    """Track n of the mock recording. The demo clip has one audio stream, so every track is that stream (-c copy, once)."""
    if n in TRACKS:
        return TRACKS[n]
    ff = shutil.which("ffmpeg")
    if not ff:
        return None
    out = os.path.join(TRACK_DIR, f"{n}.m4a")
    subprocess.run([ff, "-v", "error", "-y", "-i", CLIP, "-map", "0:a:0", "-c", "copy", out], check=True)
    TRACKS[n] = out
    return out


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--port", type=int, default=8765)
    ap.add_argument("--token", default=secrets.token_hex(16))
    ap.add_argument("--empty", action="store_true", help="an empty library (first run)")
    ap.add_argument("--real", action="store_true", help="add the 9 real games of 2026-12-01/02 + 2 mock queue-only files")
    ap.add_argument("--recorder", default="idle", choices=["idle", "recording", "unknown"])
    ap.add_argument("--rec", default="idle", choices=["off", "idle", "recording-league", "recording-fortnite", "finishing", "notrunning", "missing"],
                    help="the mocked /api/recorder state (a page's ?rec= overrides it)")
    ap.add_argument("--upd", default="none", choices=["none", "ready-manual", "ready-auto", "restart", "applied", "error"], help="the mocked /api/update state")
    ap.add_argument("--fb", default="ok", choices=["ok", "slow", "fail", "429"], help="how the mocked POST /api/feedback answers")
    ap.add_argument("--no-fortnite-found", action="store_true", help="/api/recorder says fortniteFound false")
    ap.add_argument("--video", default=CLIP, help="file served as every recording (default: the demo clip)")
    ap.add_argument("--busy", action="append", default=[], help="game id whose Keep answers 409")
    ap.add_argument("--clips", type=int, default=0, help="seed N mock clips into the Clips folder")
    ap.add_argument("--tracks", default="real", choices=["real", "all"], help="/api/tracks: real = 5 tracks, Spotify silent (his case); all = all 5 audible (a page's ?tracks= overrides it)")
    ap.add_argument("--clip", default="ok", choices=["ok", "slow", "busy", "fail", "old"], help="how POST /api/clip answers (a page's ?clip= overrides it)")
    ARGS = ap.parse_args()
    if not re.fullmatch(r"[0-9a-f]{32}", ARGS.token):
        sys.exit("--token must be 32 lowercase hex chars")
    TOKEN = ARGS.token
    VIDEO = os.path.abspath(ARGS.video)
    STORE = Store(ARGS.empty)
    if ARGS.real and not ARGS.empty:
        STORE.add_real()
    STORE.busy = set(ARGS.busy)
    if ARGS.clips and not ARGS.empty:
        seed_clips(ARGS.clips)
    WINDOW_LOG = []
    srv = ThreadingHTTPServer(("127.0.0.1", ARGS.port), Handler)
    srv.daemon_threads = True
    print(f"http://127.0.0.1:{ARGS.port}/{TOKEN}/review/index.html", flush=True)
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        shutil.rmtree(TRACK_DIR, ignore_errors=True)
