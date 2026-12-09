use crate::aes::Aes256;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const FILE_MAGIC: u32 = 0x1CA2_E27F;
const NETWORK_MAGIC: u32 = 0x2CF5_A13D;
/// A single event chunk is a few hundred bytes; anything bigger than this is not a real event.
const MAX_EVENT_CHUNK: usize = 1 << 20;
/// Hard stop so a corrupt file can never make us loop for long.
const MAX_CHUNKS: usize = 200_000;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    /// The file is not (or no longer) in the format this crate understands.
    Format(String),
    /// `me` was not given and cannot be derived reliably from the replay alone.
    NoLocalPlayer(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Format(s) => write!(f, "replay format: {s}"),
            Error::NoLocalPlayer(s) => write!(f, "local player unknown: {s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
fn fmt_err<T>(s: impl Into<String>) -> Result<T, Error> {
    Err(Error::Format(s.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The local player eliminated someone.
    Kill,
    /// The local player knocked someone down.
    Knock,
    /// The local player was eliminated.
    Death,
    /// The local player was knocked down.
    Knocked,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Elim {
    /// Seconds from replay start.
    pub t_s: f64,
    pub kind: Kind,
    pub weapon: Option<String>,
    /// True on exactly one event per elimination the game credits to the local player (see [`ReplayInfo::credited_elims`]).
    /// It is the Kill event when the local player delivered the elimination (a finish, or an outright kill with no
    /// knock) and the Knock event when someone else (a teammate, bleed-out, squad wipe) finished a victim whose last
    /// knock was the local player's. Always false for Death/Knocked. So the credited moment is the victim's death
    /// time when the local player dealt the final blow, and the knock time otherwise.
    pub credited: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReplayInfo {
    /// Recording start from the file meta, in ms.
    ///
    /// WARNING (measured on 8 real replays): Fortnite writes the machine's LOCAL wall clock here, not UTC. The number is
    /// "local time as if it were UTC" (it equals the time in the file name, to the ms). To get a real UTC instant add the
    /// local UTC offset: use [`ReplayInfo::start_utc_ms_with_offset`]. It sits 13-25 ms after the
    /// `LogDemo: UReplaySubsystem::RecordReplay: Starting recording` line of the Fortnite log, which is replay t=0.
    pub started_utc_ms: Option<i64>,
    pub length_s: f64,
    pub events: Vec<Elim>,
    /// Eliminations counted by the game's own end-of-match stats event (the local player's).
    pub stats_elims: Option<u32>,
    /// Eliminations credited to the local player by the squad credit rule (equals `stats_elims` on all 8 verified
    /// replays; see `credit` docs in parse.rs) = number of events with `credited == true`.
    pub credited_elims: u32,
    /// Final placement (1 = victory).
    pub placement: Option<u32>,
    /// Game build, e.g. "++Fortnite+Release-44.00 cl61084164".
    pub version: String,
}

/// One raw event, before interpretation.
#[derive(Debug, Clone)]
pub struct RawEvent {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub start_ms: u32,
    pub end_ms: u32,
    pub data: Vec<u8>,
}

struct Meta {
    length_ms: u32,
    changelist: u32,
    timestamp: Option<i64>,
    encrypted: bool,
    live: bool,
    key: Vec<u8>,
}

#[derive(Default)]
struct Header {
    engine_net: u32,
    major: u16,
    minor: u16,
    patch: u16,
    changelist: u32,
    branch: String,
}

/// Bounds-checked little-endian cursor over a byte slice. Never panics.
pub(crate) struct Cur<'a> {
    b: &'a [u8],
    pub p: usize,
}

impl<'a> Cur<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Cur { b, p: 0 }
    }
    pub fn left(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.left() {
            return fmt_err(format!("read of {n} bytes at {} past end ({})", self.p, self.b.len()));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    pub fn skip(&mut self, n: usize) -> Result<(), Error> {
        self.take(n).map(|_| ())
    }
    pub fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, Error> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub fn u32(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub fn i32(&mut self) -> Result<i32, Error> {
        Ok(self.u32()? as i32)
    }
    pub fn i64(&mut self) -> Result<i64, Error> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    /// Unreal FString: i32 length (negative = UTF-16 code units), includes the terminating NUL.
    pub fn fstring(&mut self) -> Result<String, Error> {
        let n = self.i32()?;
        if n == 0 {
            return Ok(String::new());
        }
        if n > 0 {
            let n = n as usize;
            if n > 4096 {
                return fmt_err("FString too long");
            }
            let s = self.take(n)?;
            let s = &s[..n - 1];
            Ok(String::from_utf8_lossy(s).into_owned())
        } else {
            let n = n.checked_neg().ok_or_else(|| Error::Format("FString len".into()))? as usize;
            if n > 4096 {
                return fmt_err("FString too long");
            }
            let s = self.take(n * 2)?;
            let u: Vec<u16> = s.chunks_exact(2).take(n - 1).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            Ok(String::from_utf16_lossy(&u))
        }
    }
}

fn read_exact_at<R: Read>(r: &mut R, n: usize) -> Result<Vec<u8>, Error> {
    let mut v = vec![0u8; n];
    r.read_exact(&mut v)?;
    Ok(v)
}

fn parse_meta(r: &mut (impl Read + Seek)) -> Result<Meta, Error> {
    // The meta is small; read a generous prefix and parse it from memory.
    let mut buf = Vec::new();
    r.by_ref().take(4096).read_to_end(&mut buf)?;
    let mut c = Cur::new(&buf);
    if c.u32()? != FILE_MAGIC {
        return fmt_err("bad file magic");
    }
    let file_version = c.u32()?;
    if !(1..=32).contains(&file_version) {
        return fmt_err(format!("unexpected file version {file_version}"));
    }
    if file_version >= 2 {
        // HISTORY_CUSTOM_VERSIONS
        let n = c.u32()? as usize;
        if n > 64 {
            return fmt_err("custom version count");
        }
        c.skip(n * 20)?;
    }
    let length_ms = c.u32()?;
    let _network_version = c.u32()?;
    let changelist = c.u32()?;
    let _friendly = c.fstring()?;
    let live = c.u32()? != 0;
    let mut timestamp = None;
    if file_version >= 3 {
        let t = c.i64()?;
        // .NET DateTime.ToBinary / FDateTime ticks: 100 ns since 0001-01-01, top 2 bits = kind.
        let ticks = t & 0x3FFF_FFFF_FFFF_FFFF;
        timestamp = Some((ticks - 621_355_968_000_000_000) / 10_000);
    }
    if file_version >= 4 {
        let _compressed = c.u32()?;
    }
    let mut encrypted = false;
    let mut key = Vec::new();
    if file_version >= 6 {
        encrypted = c.u32()? != 0;
        let n = c.u32()? as usize;
        if n > 64 {
            return fmt_err("encryption key size");
        }
        key = c.take(n)?.to_vec();
    }
    if !live && encrypted && key.len() != 32 {
        return fmt_err(format!("encrypted replay with {}-byte key", key.len()));
    }
    r.seek(SeekFrom::Start(c.p as u64))?;
    Ok(Meta { length_ms, changelist, timestamp, encrypted, live, key })
}

fn parse_header(d: &[u8]) -> Result<Header, Error> {
    let mut c = Cur::new(d);
    if c.u32()? != NETWORK_MAGIC {
        return fmt_err("bad network magic in header chunk");
    }
    let net = c.u32()?;
    if net >= 17 {
        // HISTORY_USE_CUSTOM_VERSION
        let n = c.u32()? as usize;
        if n > 64 {
            return fmt_err("header custom version count");
        }
        c.skip(n * 20)?;
    }
    let _checksum = c.u32()?;
    let engine_net = c.u32()?;
    let _game_proto = c.u32()?;
    if net >= 12 {
        c.skip(16)?; // header guid
    }
    let mut h = Header { engine_net, ..Default::default() };
    if net >= 14 {
        h.major = c.u16()?;
        h.minor = c.u16()?;
        h.patch = c.u16()?;
        h.changelist = c.u32()?;
        h.branch = c.fstring()?;
    }
    Ok(h)
}

/// Walk the chunk list, calling `on_chunk(type, data)` for header (0) and event (3) chunks only.
fn walk_chunks<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
    mut on_chunk: impl FnMut(u32, Vec<u8>) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut pos = r.stream_position()?;
    let mut n = 0usize;
    while pos < file_len {
        n += 1;
        if n > MAX_CHUNKS {
            return fmt_err("too many chunks");
        }
        if file_len - pos < 8 {
            return fmt_err("truncated chunk header");
        }
        let hdr = read_exact_at(r, 8)?;
        let ty = u32::from_le_bytes(hdr[0..4].try_into().unwrap());
        let size = i32::from_le_bytes(hdr[4..8].try_into().unwrap());
        if size < 0 || (size as u64) > file_len - (pos + 8) {
            return fmt_err(format!("chunk type {ty} size {size} runs past end of file (truncated?)"));
        }
        let size = size as usize;
        match ty {
            0 | 3 => {
                if size > MAX_EVENT_CHUNK {
                    return fmt_err("oversized header/event chunk");
                }
                let data = read_exact_at(r, size)?;
                on_chunk(ty, data)?;
            }
            1 | 2 => {
                r.seek(SeekFrom::Current(size as i64))?;
            }
            other => return fmt_err(format!("unknown chunk type {other}")),
        }
        pos += 8 + size as u64;
    }
    Ok(())
}

fn parse_event_chunk(d: &[u8], meta: &Meta, aes: Option<&Aes256>) -> Result<RawEvent, Error> {
    let mut c = Cur::new(d);
    let id = c.fstring()?;
    let group = c.fstring()?;
    let metadata = c.fstring()?;
    let start_ms = c.u32()?;
    let end_ms = c.u32()?;
    let size = c.i32()?;
    if size < 0 || size as usize > c.left() {
        return fmt_err("event payload size");
    }
    let raw = c.take(size as usize)?;
    let data = if meta.encrypted {
        let aes = aes.ok_or_else(|| Error::Format("no key".into()))?;
        aes.decrypt_ecb_pkcs7(raw).ok_or_else(|| Error::Format("event decrypt/padding failed".into()))?
    } else {
        raw.to_vec()
    };
    Ok(RawEvent { id, group, metadata, start_ms, end_ms, data })
}

/// Everything read from the file without interpreting events.
pub(crate) struct Scan {
    meta: Meta,
    header: Header,
    events: Vec<RawEvent>,
}

fn scan<R: Read + Seek>(r: &mut R, file_len: u64) -> Result<Scan, Error> {
    let meta = parse_meta(r)?;
    if meta.live {
        return fmt_err("replay is still being recorded (IsLive)");
    }
    let aes = if meta.encrypted {
        let k: [u8; 32] = meta.key.as_slice().try_into().map_err(|_| Error::Format("key size".into()))?;
        Some(Aes256::new(&k))
    } else {
        None
    };
    let mut header: Option<Header> = None;
    let mut events = Vec::new();
    walk_chunks(r, file_len, |ty, data| {
        if ty == 0 {
            if header.is_none() {
                header = Some(parse_header(&data)?);
            }
        } else {
            events.push(parse_event_chunk(&data, &meta, aes.as_ref())?);
        }
        Ok(())
    })?;
    let header = header.ok_or_else(|| Error::Format("no header chunk".into()))?;
    Ok(Scan { meta, header, events })
}

pub fn read_replay(path: &Path, me: Option<&str>) -> Result<ReplayInfo, Error> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let s = scan(&mut f, len)?;
    interpret(s, me)
}

/// Same as [`read_replay`] on an in-memory file (used by the tests).
pub fn read_replay_bytes(bytes: &[u8], me: Option<&str>) -> Result<ReplayInfo, Error> {
    let mut c = std::io::Cursor::new(bytes);
    let s = scan(&mut c, bytes.len() as u64)?;
    interpret(s, me)
}

#[doc(hidden)]
pub fn debug_events(path: &Path) -> Result<Vec<RawEvent>, Error> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    Ok(scan(&mut f, len)?.events)
}

/// Fortnite's `EFortWeaponType` byte (names from xNocken/replay-reader Enums/EFortWeaponType.json, MIT); bigger values
/// exist in 44.00 and are returned as `type<N>`.
fn weapon_name(g: u8) -> Option<String> {
    const N: [&str; 16] = [
        "None", "RangedAny", "Pistol", "Shotgun", "Rifle", "SMG", "Sniper", "GrenadeLauncher", "RocketLauncher", "Bow",
        "Minigun", "LMG", "BiplaneGun", "MeleeAny", "Harvesting", "MAX",
    ];
    match g {
        0 => None,
        1..=14 => Some(N[g as usize].to_string()),
        _ => Some(format!("type{g}")),
    }
}

/// One `playerElim` event. Ids are the 16 raw bytes of the Epic account id as lowercase hex (32 chars), or "" for
/// bots / the storm.
struct ElimRec {
    t_s: f64,
    victim: String,
    killer: String,
    gun: u8,
    knocked: bool,
}

/// Layout of a `playerElim` event payload, verified on Fortnite 44.00 (event version 10, engine net version 45):
///   i32 version (10) | u8 unknown | 2 x (FQuat 4xf64 + FVector 3xf64 location + FVector 3xf64 scale = 80 bytes)
///   (eliminated, then eliminator) | player | player | u8 gun type | u32 knocked | (4 trailing bytes)
/// player = u8 type (0x11 player: u8 n, n id bytes | 0x10 named bot: FString | 0x03 bot).
/// Same structure as FortniteReplayDecompressor ParseElimination / xNocken parsePlayerElim (both skip the transforms).
fn parse_elim(ev: &RawEvent) -> Result<ElimRec, Error> {
    let mut c = Cur::new(&ev.data);
    let version = c.i32()?;
    if version < 6 {
        return fmt_err(format!("playerElim event version {version} not supported (need >= 6)"));
    }
    c.skip(1 + 160)?;
    let player = |c: &mut Cur| -> Result<String, Error> {
        match c.u8()? {
            0x11 => {
                let n = c.u8()? as usize;
                if n == 0 || n > 32 {
                    return fmt_err("player id size");
                }
                Ok(c.take(n)?.iter().map(|b| format!("{b:02x}")).collect())
            }
            0x10 => {
                c.fstring()?;
                Ok(String::new())
            }
            0x03 => Ok(String::new()),
            t => fmt_err(format!("unknown player type {t:#x} in playerElim (layout changed?)")),
        }
    };
    let victim = player(&mut c)?;
    let killer = player(&mut c)?;
    let gun = c.u8()?;
    let knocked = match c.u32()? {
        0 => false,
        1 => true,
        v => return fmt_err(format!("knocked flag {v}")),
    };
    Ok(ElimRec { t_s: ev.start_ms as f64 / 1000.0, victim, killer, gun, knocked })
}

fn norm_id(s: &str) -> String {
    s.chars().filter(|c| *c != '-').flat_map(|c| c.to_lowercase()).collect()
}

/// Pull the local Epic account id out of a Fortnite client log (`...process_user_login] Successfully logged in user.
/// UserId=[<32 hex>] ...`). The recorder already reads this log; the id is what [`read_replay`] wants as `me`.
pub fn account_id_from_log(log_text: &str) -> Option<String> {
    let i = log_text.find("UserId=[")? + "UserId=[".len();
    let rest = &log_text[i..];
    let id = &rest[..rest.find(']')?];
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(id.to_ascii_lowercase())
    } else {
        None
    }
}

impl ReplayInfo {
    /// Real UTC start in ms, given the local UTC offset in seconds (e.g. -18000 for EST) that was in force on the
    /// recording machine at the start of the match.
    pub fn start_utc_ms_with_offset(&self, local_utc_offset_s: i32) -> Option<i64> {
        self.started_utc_ms.map(|m| m - local_utc_offset_s as i64 * 1000)
    }
}

fn interpret(s: Scan, me: Option<&str>) -> Result<ReplayInfo, Error> {
    let branch = s.header.branch.clone();
    let cl = if s.header.changelist != 0 { s.header.changelist } else { s.meta.changelist };
    let version = format!("{} cl{} net{}", if branch.is_empty() { "unknown".to_string() } else { branch }, cl, s.header.engine_net);

    let mut stats_elims = None;
    let mut placement = None;
    let mut recs = Vec::new();
    for ev in &s.events {
        if ev.group == "playerElim" {
            recs.push(parse_elim(ev)?);
        } else if ev.metadata == "AthenaMatchStats" {
            // u32 unknown | f32 accuracy | u32 assists | u32 eliminations | ...
            let mut c = Cur::new(&ev.data);
            c.skip(12)?;
            stats_elims = Some(c.u32()?);
        } else if ev.metadata == "AthenaMatchTeamStats" {
            // u32 unknown | u32 position | u32 total players
            let mut c = Cur::new(&ev.data);
            c.skip(4)?;
            placement = Some(c.u32()?);
        }
    }

    let me = match me {
        Some(m) => {
            let m = norm_id(m);
            if m.len() != 32 || !m.bytes().all(|b| b.is_ascii_hexdigit()) {
                return fmt_err("`me` must be a 32-hex-digit Epic account id");
            }
            m
        }
        None => {
            return Err(Error::NoLocalPlayer(
                "the replay does not say which player recorded it; pass the account id from the Fortnite log (account_id_from_log)".into(),
            ))
        }
    };

    // Credit rule (found on 8 real 44.00 squad replays, matches the game's own stats count 8 of 8). A victim "life"
    // runs from its first knock to its elimination (ids can come back after a reboot, so a life ends at each elim).
    //  * the knocker is the LAST knock of the life before the elimination (a revived-and-reknocked player belongs to
    //    the second knocker; a plain "first knock" rule is wrong on 1 of 8);
    //  * the elimination is credited to that knocker, whoever lands the final blow (finish, thirst, bleed-out, squad wipe);
    //  * with no knock in the life it is credited to the player who eliminated them;
    //  * a knock whose victim is never eliminated before the replay ends is not credited.
    // Bots/storm have no id, so lives cannot be tracked: an outright elimination of an id-less victim is credited to
    // its killer (NOT VERIFIED, no such case near the local player in the test data).
    let mut order: Vec<&ElimRec> = recs.iter().collect();
    order.sort_by(|a, b| a.t_s.partial_cmp(&b.t_s).unwrap_or(std::cmp::Ordering::Equal));
    let mut events: Vec<Elim> = Vec::new();
    // victim -> (knocker, index of the local player's Knock event if the knocker is the local player)
    let mut open: std::collections::HashMap<&str, (&str, Option<usize>)> = std::collections::HashMap::new();
    for r in order {
        let weapon = weapon_name(r.gun);
        let mine_idx;
        if r.victim == me {
            events.push(Elim { t_s: r.t_s, kind: if r.knocked { Kind::Knocked } else { Kind::Death }, weapon, credited: false });
            continue;
        } else if r.killer == me {
            events.push(Elim { t_s: r.t_s, kind: if r.knocked { Kind::Knock } else { Kind::Kill }, weapon, credited: false });
            mine_idx = Some(events.len() - 1);
        } else {
            mine_idx = None;
        }
        if r.victim.is_empty() {
            if !r.knocked && r.killer == me {
                events[mine_idx.unwrap()].credited = true;
            }
            continue;
        }
        if r.knocked {
            let k = if r.killer == me { (me.as_str(), mine_idx) } else { (r.killer.as_str(), None) };
            open.insert(r.victim.as_str(), k);
        } else {
            let (owner, knock_idx) = open.remove(r.victim.as_str()).unwrap_or((r.killer.as_str(), None));
            if owner == me {
                // the final blow is mine -> the Kill event carries the credit, otherwise my Knock event does
                match (r.killer == me, mine_idx, knock_idx) {
                    (true, Some(i), _) => events[i].credited = true,
                    (_, _, Some(i)) => events[i].credited = true,
                    _ => {}
                }
            }
        }
    }

    let credited_elims = events.iter().filter(|e| e.credited).count() as u32;
    Ok(ReplayInfo {
        started_utc_ms: s.meta.timestamp,
        length_s: s.meta.length_ms as f64 / 1000.0,
        events,
        stats_elims,
        credited_elims,
        placement,
        version,
    })
}

