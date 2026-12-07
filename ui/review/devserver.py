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
        if empty:
            return
        g = load("lcu-games-4000001310-ranked.json")
        t = load("lcu-game-timelines-4000001310-ranked.json")
        sc = load("sidecar-NA1_4000001310.json")
        sc["marks"] = [{"t": 491.0, "game_s": 491.0}, {"t": 904.0, "game_s": 904.0}]  # MOCK F3 marks (the real game had none)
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
                ok = (len(seg) == 2 and seg[1] in ("minimize", "maximize", "restore", "close", "drag")) or \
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
                    return self.send_json([{"n": 1, "name": "Mix"}, {"n": 2, "name": "Game"}, {"n": 3, "name": "Spotify"}, {"n": 4, "name": "Discord"}])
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
        return self.error(404 if verb == "GET" else 405, "no such endpoint")

    do_GET = do_HEAD = do_POST = do_PUT = do_DELETE = lambda self: self.route()


DEFAULT_SETTINGS = {
    "v": 1,
    "recording": {"home": "", "leagueFolder": "", "championCapGB": 200, "unrankedKeep": 3,
                  "recordQueues": {"rankedSolo": True, "rankedFlex": True, "normal": True, "aram": True, "arena": True, "other": True},
                  "markKey": "F3", "trimLoadingScreen": True},
    "video": {"cq": 22, "maxMbps": 12, "fps": 60, "keyframeSeconds": 1},
    "audio": {"spotifyExe": "Spotify.exe", "discordExe": "Discord.exe", "micInMix": True},
    "integrations": {"streamConsolePing": False, "fpsLog": False, "alertCommand": ""},
    "review": {"leadDeath": 8, "leadKill": 5, "leadNote": 3, "leadMark": 10, "defaultAudio": "Mix", "defaultSpeed": 1,
               "timelineInFullscreen": False, "openOn": "library"},
}
SETTINGS = json.loads(json.dumps(DEFAULT_SETTINGS))   # the fake settings.json, in memory
# keys the fake "installed recorder" honours (the rest get the "recorder update needed" tag)
RECORDER_READS = ["recording.home", "recording.championCapGB", "recording.unrankedKeep", "recording.recordQueues",
                  "recording.markKey", "recording.trimLoadingScreen", "video.cq", "video.maxMbps", "video.fps",
                  "audio.micInMix", "integrations.streamConsolePing"]   # not listed: keyframeSeconds, the two exe names, alertCommand, fpsLog
RANGES = {"recording.championCapGB": (20, 4000), "recording.unrankedKeep": (0, 50), "video.cq": (15, 35), "video.maxMbps": (4, 60),
          "video.keyframeSeconds": (1, 4), "review.leadDeath": (0, 30), "review.leadKill": (0, 30), "review.leadNote": (0, 30), "review.leadMark": (0, 30)}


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
    if get("recording.markKey") not in ["F%d" % i for i in range(1, 13)]:
        return "recording.markKey", "must be F1 to F12"
    if get("video.fps") not in (30, 60):
        return "video.fps", "must be 30 or 60"
    for k in ("audio.spotifyExe", "audio.discordExe"):
        if not isinstance(get(k), str) or not get(k).strip():
            return k, "can't be empty"
    for k in ("recording.trimLoadingScreen", "audio.micInMix", "integrations.streamConsolePing", "integrations.discordAlerts", "review.timelineInFullscreen"):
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
    ap.add_argument("--video", default=CLIP, help="file served as every recording (default: the demo clip)")
    ap.add_argument("--busy", action="append", default=[], help="game id whose Keep answers 409")
    ARGS = ap.parse_args()
    if not re.fullmatch(r"[0-9a-f]{32}", ARGS.token):
        sys.exit("--token must be 32 lowercase hex chars")
    TOKEN = ARGS.token
    VIDEO = os.path.abspath(ARGS.video)
    STORE = Store(ARGS.empty)
    if ARGS.real and not ARGS.empty:
        STORE.add_real()
    STORE.busy = set(ARGS.busy)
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
