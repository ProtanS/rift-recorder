//! The recordings library: scan G:\LeagueReview, ids, and keep/unkeep (move into Kept\ and back).
use crate::util::iso_utc;
use rift_core::config::{CLIPS_DIR_NAME, FORTNITE_DIR, KEPT_DIR_NAME, RANKED_QUEUES, UNRANKED_DIR_NAME};
use rift_core::naming::champ_folder;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[derive(Debug, Clone)]
pub struct Entry {
    /// match_id or the file stem
    pub id: String,
    pub match_id: Option<String>,
    pub abs: PathBuf,
    /// relative to home, `/` separators
    pub rel: String,
    /// "" (directly in home), "Kept", "Unranked", "<Champion>"
    pub folder: String,
    pub size: u64,
    pub modified: i64,
    /// the raw sidecar
    pub sidecar: Option<Value>,
}

impl Entry {
    pub fn kept(&self) -> bool {
        self.folder == KEPT_DIR_NAME
    }

    /// The sidecar's champion; else the one in the recorder's file name "YYYY-MM-DD HH-MM <Champion> (NA1_123).mp4"
    /// (OBS-era recordings have no sidecar: Jason's kept Twitch game, 2026-11-30).
    pub fn champion(&self) -> Option<String> {
        if let Some(c) = self.sidecar.as_ref().and_then(|s| s.get("champion")).and_then(|c| c.as_str()).filter(|s| !s.trim().is_empty()) {
            return Some(c.to_string());
        }
        champion_from_name(self.abs.file_stem()?.to_str()?)
    }

    /// "fortnite" or "league": the sidecar's `game` (League sidecars have none); a file still in the Fortnite folder
    /// whose sidecar is not written yet counts as Fortnite too.
    pub fn game(&self) -> &'static str {
        let g = self.sidecar.as_ref().and_then(|s| s.get("game")).and_then(Value::as_str);
        if g == Some(rift_core::naming::GAME_FORTNITE) || (g.is_none() && self.folder == FORTNITE_DIR) {
            "fortnite"
        } else {
            "league"
        }
    }

    pub fn game_id(&self) -> Option<u64> {
        self.match_id.as_deref().and_then(|m| m.rsplit_once('_')).and_then(|(_, n)| n.parse().ok())
    }

    pub fn to_json(&self, summary: Option<Value>) -> Value {
        json!({
            "id": self.id, "matchId": self.match_id, "game": self.game(), "path": self.rel, "folder": self.folder, "kept": self.kept(),
            "sizeBytes": self.size, "modified": iso_utc(self.modified),
            "sidecar": self.sidecar, "match": summary,
        })
    }
}

/// "PLATFORM_digits" (NA1_4000001310).
pub fn is_match_id(s: &str) -> bool {
    match s.split_once('_') {
        Some((p, n)) => !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric()) && !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// "2026-10-14 02-43 Twitch (NA1_4000000232)" -> "Twitch"; "2026-10-14 02-43 Lee Sin (NA1_1)" -> "Lee Sin".
/// The recorder's names start with a date and a time; anything else gives None.
pub fn champion_from_name(stem: &str) -> Option<String> {
    let base = match stem.rfind('(') { Some(i) => &stem[..i], None => stem };
    let mut words = base.split_whitespace();
    let (d, t) = (words.next()?, words.next()?);
    let dateish = |s: &str| s.len() >= 8 && s.chars().all(|c| c.is_ascii_digit() || c == '-');
    if !dateish(d) || !t.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return None;
    }
    let champ = words.collect::<Vec<_>>().join(" ");
    (!champ.is_empty()).then_some(champ)
}

#[cfg(test)]
mod name_tests {
    use super::champion_from_name;
    #[test]
    fn champion_from_recorder_names() {
        assert_eq!(champion_from_name("2026-10-14 02-43 Twitch (NA1_4000000232)").as_deref(), Some("Twitch"));
        assert_eq!(champion_from_name("2026-10-14 02-43 Lee Sin (NA1_1)").as_deref(), Some("Lee Sin"));
        assert_eq!(champion_from_name("2026-11-27 00-44-42").as_deref(), None);
        assert_eq!(champion_from_name("clip").as_deref(), None);
    }
}

/// The last "(NA1_123)" group in a file name.
pub fn match_id_from_name(stem: &str) -> Option<String> {
    let mut found = None;
    let mut rest = stem;
    while let Some(i) = rest.find('(') {
        let after = &rest[i + 1..];
        if let Some(j) = after.find(')') {
            if is_match_id(&after[..j]) {
                found = Some(after[..j].to_string());
            }
            rest = &after[j + 1..];
        } else {
            break;
        }
    }
    found
}

fn mtime(md: &fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn videos_in(dir: &Path, folder: &str, out: &mut Vec<Entry>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if !md.is_file() || p.extension().and_then(|x| x.to_str()).map_or(true, |x| !x.eq_ignore_ascii_case("mp4")) {
            continue;
        }
        let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
        let sidecar: Option<Value> = fs::read_to_string(p.with_extension("json")).ok().and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok());
        let from_sidecar = sidecar.as_ref().and_then(|s| s.get("match_id")).and_then(Value::as_str).filter(|m| is_match_id(m)).map(str::to_string);
        let match_id = from_sidecar.or_else(|| match_id_from_name(&stem));
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let rel = if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") };
        out.push(Entry { id: match_id.clone().unwrap_or(stem), match_id, abs: p, rel, folder: folder.to_string(), size: md.len(), modified: mtime(&md), sidecar });
    }
}

/// All games: *.mp4 directly in `home` and one level down in every folder that is not a dot-folder and not Clips\ (the
/// clips Jason cut are not games; they have their own list). Newest first.
pub fn scan(home: &Path) -> Vec<Entry> {
    let mut out = Vec::new();
    videos_in(home, "", &mut out);
    if let Ok(rd) = fs::read_dir(home) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.eq_ignore_ascii_case(CLIPS_DIR_NAME) || !e.metadata().map_or(false, |m| m.is_dir()) {
                continue;
            }
            videos_in(&e.path(), &name, &mut out);
        }
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.rel.cmp(&b.rel)));
    out
}

pub fn find(home: &Path, id: &str) -> Option<Entry> {
    scan(home).into_iter().find(|e| e.id == id)
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeepError {
    /// 409: being written or open elsewhere
    Busy(String),
    /// 409: the destination already has a file with that name (nothing is overwritten)
    Exists(String),
    Io(String),
}

/// Where an unkept game goes back to: Unranked\ for known non-ranked queues and unknown champions, else <Champion>\.
pub fn unkeep_folder(home: &Path, champion: Option<&str>, queue: Option<u32>) -> PathBuf {
    let ranked = queue.map_or(true, |q| RANKED_QUEUES.contains(&q));
    let folder = champ_folder(champion);
    if !ranked || champion.is_none() || folder == rift_core::config::UNKNOWN_CHAMPION {
        home.join(UNRANKED_DIR_NAME)
    } else {
        home.join(folder)
    }
}

/// A recording still being written or finalised: a sibling .part / .tmp / .recording marker, or modified in the last 3 s.
pub fn is_in_flux(mp4: &Path, now: i64) -> bool {
    let name = mp4.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let stem = mp4.file_stem().and_then(|n| n.to_str()).unwrap_or("");
    let dir = mp4.parent().unwrap_or(Path::new("."));
    if ["part", "tmp", "recording"].iter().any(|x| dir.join(format!("{name}.{x}")).exists() || dir.join(format!("{stem}.{x}")).exists()) {
        return true;
    }
    fs::metadata(mp4).map_or(false, |m| now - mtime(&m) < 3)
}

fn is_busy(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32) | Some(5)) || e.kind() == std::io::ErrorKind::PermissionDenied
}

/// Move that never replaces `to`: hard-link (fails if `to` exists, even if it appeared a moment ago) then unlink `from`.
/// Falls back to an exists-check + rename where hard links are unavailable.
fn move_file(from: &Path, to: &Path) -> Result<(), KeepError> {
    let taken = || KeepError::Exists(format!("a file with that name already exists in {}", to.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()).unwrap_or("the destination")));
    match fs::hard_link(from, to) {
        Ok(()) => {
            return fs::remove_file(from).map_err(|e| {
                let _ = fs::remove_file(to);
                if is_busy(&e) { KeepError::Busy(format!("{} is open elsewhere", from.display())) } else { KeepError::Io(format!("move {} -> {}: {e}", from.display(), to.display())) }
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(taken()),
        Err(_) => {}
    }
    if to.exists() {
        return Err(taken());
    }
    fs::rename(from, to).map_err(|e| {
        // Windows: ERROR_SHARING_VIOLATION 32 / ERROR_ACCESS_DENIED 5 = open elsewhere
        if is_busy(&e) {
            KeepError::Busy(format!("{} is open elsewhere", from.display()))
        } else {
            KeepError::Io(format!("move {} -> {}: {e}", from.display(), to.display()))
        }
    })
}

/// Moves the mp4 and its sidecar into Kept\ (kept = true) or back (false). Same drive: a rename. Returns the new mp4 path.
pub fn set_kept(home: &Path, e: &Entry, kept: bool, queue: Option<u32>, now: i64) -> Result<PathBuf, KeepError> {
    if e.kept() == kept {
        return Ok(e.abs.clone());
    }
    if is_in_flux(&e.abs, now) {
        return Err(KeepError::Busy("that recording is still being written".into()));
    }
    let dest_dir = if kept {
        home.join(KEPT_DIR_NAME)
    } else if e.game() == "fortnite" {
        home.join(FORTNITE_DIR) // a Fortnite recording goes back to its own folder, never to a champion or Unranked
    } else {
        unkeep_folder(home, e.champion().as_deref(), queue)
    };
    let name = e.abs.file_name().ok_or_else(|| KeepError::Io("no file name".into()))?;
    let dest = dest_dir.join(name);
    let (js, jd) = (e.abs.with_extension("json"), dest.with_extension("json"));
    let folder_name = dest_dir.file_name().and_then(|n| n.to_str()).unwrap_or("the destination");
    if dest.exists() || (js.exists() && jd.exists()) {
        return Err(KeepError::Exists(format!("a file with that name already exists in {folder_name}")));
    }
    fs::create_dir_all(&dest_dir).map_err(|er| KeepError::Io(er.to_string()))?;
    move_file(&e.abs, &dest)?;
    if js.exists() {
        if let Err(er) = move_file(&js, &jd) {
            let _ = fs::rename(&dest, &e.abs); // keep the pair together
            return Err(er);
        }
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    pub struct Tmp(pub PathBuf);
    impl Tmp {
        pub fn new(name: &str) -> Tmp {
            let p = std::env::temp_dir().join(format!("rift-review-test-{}-{}-{}", std::process::id(), name, N.fetch_add(1, Ordering::SeqCst)));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Tmp(p)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub fn put(path: &Path, data: &str, mtime: u64) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
        let f = fs::OpenOptions::new().write(true).open(path).unwrap();
        f.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(mtime)).unwrap();
    }

    const SIDECAR: &str = r#"{"match_id":"NA1_4000001310","champion":"Rengar","recorded":"2026-11-26 21-17","duration_s":1702,"loading_trimmed":true,"original":"x.mp4","marks":[]}"#;

    fn fake_home() -> Tmp {
        let t = Tmp::new("lib");
        let h = &t.0;
        put(&h.join("Rengar").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4"), "v1", 2000);
        put(&h.join("Rengar").join("2026-11-26 21-17 Rengar (NA1_4000001310).json"), SIDECAR, 2000);
        put(&h.join("Kept").join("2026-10-14 02-43 Twitch (NA1_4000000232).mp4"), "v2", 1000);
        put(&h.join("Unranked").join("2026-11-30 aram.mp4"), "v3", 3000);
        put(&h.join("loose.MP4"), "v4", 500);
        put(&h.join(".review").join("hidden.mp4"), "no", 9000);
        put(&h.join(".recording").join("live.mp4"), "no", 9000);
        put(&h.join("Rengar").join("notes.txt"), "no", 9000);
        t
    }

    #[test]
    fn scan_lists_games_newest_first_and_skips_dot_folders() {
        let t = fake_home();
        let g = scan(&t.0);
        let ids: Vec<&str> = g.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["2026-11-30 aram", "NA1_4000001310", "NA1_4000000232", "loose"]);
        let r = &g[1];
        assert_eq!(r.rel, "Rengar/2026-11-26 21-17 Rengar (NA1_4000001310).mp4");
        assert_eq!(r.folder, "Rengar");
        assert!(!r.kept());
        assert_eq!(r.size, 2);
        assert_eq!(r.champion().as_deref(), Some("Rengar"));
        assert_eq!(r.game_id(), Some(4000001310));
        assert!(g[2].kept());
        assert!(g[2].sidecar.is_none());
        assert_eq!(g[2].match_id.as_deref(), Some("NA1_4000000232"));
        assert_eq!(g[3].folder, "");
        assert_eq!(g[0].match_id, None);
    }

    /// Clips\\ holds the clips Jason cut, not games: never in the library, with or without a sidecar, in any letter case.
    #[test]
    fn clips_folder_is_not_in_the_library() {
        let t = fake_home();
        let h = &t.0;
        put(&h.join("Clips").join("2026-12-08 20-14 Rengar flash.mp4"), "clip", 9500);
        put(&h.join("Clips").join("2026-12-08 20-14 Rengar flash.json"), r#"{"source":"NA1_4000001310","start":1,"end":9}"#, 9500);
        put(&h.join("clips").join("lower.mp4"), "clip", 9600);
        put(&h.join("CLIPS").join("upper.mp4"), "clip", 9700);
        let g = scan(h);
        let ids: Vec<&str> = g.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, vec!["2026-11-30 aram", "NA1_4000001310", "NA1_4000000232", "loose"], "same four games as without Clips");
        assert!(find(h, "2026-12-08 20-14 Rengar flash").is_none());
        assert!(g.iter().all(|e| !e.rel.to_ascii_lowercase().starts_with("clips/")));
    }

    #[test]
    fn entry_json_shape() {
        let t = fake_home();
        let e = find(&t.0, "NA1_4000001310").unwrap();
        let j = e.to_json(None);
        assert_eq!(j["modified"], "1970-01-01T00:33:20Z");
        assert_eq!(j["kept"], false);
        assert_eq!(j["sidecar"]["champion"], "Rengar");
        assert!(j["match"].is_null());
    }

    #[test]
    fn match_id_parsing() {
        assert_eq!(match_id_from_name("a (NA1_12) b (x)").as_deref(), Some("NA1_12"));
        assert_eq!(match_id_from_name("a (not an id)"), None);
        assert!(is_match_id("EUW1_9") && !is_match_id("NA1_") && !is_match_id("NA1") && !is_match_id("NA1_1a"));
    }

    #[test]
    fn keep_and_unkeep_move_both_files() {
        let t = fake_home();
        let e = find(&t.0, "NA1_4000001310").unwrap();
        let k = set_kept(&t.0, &e, true, Some(420), 1_000_000).unwrap();
        assert_eq!(k, t.0.join("Kept").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4"));
        assert!(k.exists() && k.with_extension("json").exists());
        assert!(!e.abs.exists() && !e.abs.with_extension("json").exists());
        let e2 = find(&t.0, "NA1_4000001310").unwrap();
        assert!(e2.kept());
        let back = set_kept(&t.0, &e2, false, Some(420), 1_000_000).unwrap();
        assert_eq!(back, e.abs);
        assert!(back.with_extension("json").exists());
        // already in the wanted state: nothing to do
        assert_eq!(set_kept(&t.0, &find(&t.0, "NA1_4000001310").unwrap(), false, None, 1_000_000).unwrap(), e.abs);
    }

    #[test]
    fn fortnite_entries_are_found_marked_and_unkept_into_their_own_folder() {
        let home = fake_home();
        let h = &home.0;
        put(&h.join("Fortnite").join("2026-12-08 20-14 Fortnite.mp4"), "v", 5_000);
        put(
            &h.join("Fortnite").join("2026-12-08 20-14 Fortnite.json"),
            r#"{"match_id":"","champion":"Fortnite","recorded":"2026-12-08 20-14","duration_s":600,"loading_trimmed":false,"queue":0,"game":"fortnite","original":"x.mp4","marks":[],"events":[{"t":61.0,"kind":"death"}]}"#,
            5_000,
        );
        put(&h.join("Fortnite").join("2026-12-08 21-00 Fortnite.mp4"), "v", 6_000); // sidecar not written yet
        let all = scan(h);
        let f = all.iter().find(|e| e.rel == "Fortnite/2026-12-08 20-14 Fortnite.mp4").unwrap();
        assert_eq!((f.game(), f.match_id.clone(), f.champion().as_deref()), ("fortnite", None, Some("Fortnite")));
        assert_eq!(f.id, "2026-12-08 20-14 Fortnite");
        assert_eq!(f.to_json(None)["game"], "fortnite");
        assert_eq!(f.to_json(None)["sidecar"]["events"][0]["kind"], "death");
        assert_eq!(all.iter().find(|e| e.rel.contains("21-00")).unwrap().game(), "fortnite");
        assert!(all.iter().filter(|e| e.game() == "league").all(|e| e.to_json(None)["game"] == "league"));
        // keep, then unkeep: back into Fortnite\ whatever the queue says
        let kept = set_kept(h, f, true, Some(0), 1_000_000).unwrap();
        assert_eq!(kept, h.join("Kept").join("2026-12-08 20-14 Fortnite.mp4"));
        let k = scan(h).into_iter().find(|e| e.abs == kept).unwrap();
        assert!(k.kept() && k.game() == "fortnite");
        let back = set_kept(h, &k, false, Some(0), 1_000_000).unwrap();
        assert_eq!(back, h.join("Fortnite").join("2026-12-08 20-14 Fortnite.mp4"));
        assert!(back.with_extension("json").exists());
    }

    #[test]
    fn unkeep_destination_rules() {
        let h = Path::new("H");
        assert_eq!(unkeep_folder(h, Some("Rengar"), Some(420)), h.join("Rengar"));
        assert_eq!(unkeep_folder(h, Some("Rengar"), None), h.join("Rengar"));
        assert_eq!(unkeep_folder(h, Some("Rengar"), Some(450)), h.join("Unranked"));
        assert_eq!(unkeep_folder(h, None, Some(420)), h.join("Unranked"));
        assert_eq!(unkeep_folder(h, Some("  "), None), h.join("Unranked"));
    }

    #[test]
    fn kept_game_without_sidecar_goes_back_to_its_champion_from_the_file_name() {
        // since 2026-11-30 the champion comes from the file name when there is no sidecar (queue unknown = like ranked)
        let t = fake_home();
        let e = find(&t.0, "NA1_4000000232").unwrap();
        assert_eq!(e.champion().as_deref(), Some("Twitch"));
        let back = set_kept(&t.0, &e, false, None, 1_000_000).unwrap();
        assert_eq!(back, t.0.join("Twitch").join("2026-10-14 02-43 Twitch (NA1_4000000232).mp4"));
    }

    #[test]
    fn refuses_files_still_being_written() {
        let t = fake_home();
        let e = find(&t.0, "NA1_4000001310").unwrap();
        // modified at 2000 s: "now" 2001 is within 3 s
        assert!(matches!(set_kept(&t.0, &e, true, None, 2001), Err(KeepError::Busy(_))));
        assert!(e.abs.exists());
        // a .part marker
        put(&e.abs.with_extension("mp4.part"), "", 1);
        assert!(matches!(set_kept(&t.0, &e, true, None, 1_000_000), Err(KeepError::Busy(_))));
    }

    #[test]
    fn refuses_when_the_target_name_exists() {
        let t = fake_home();
        put(&t.0.join("Kept").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4"), "other", 1);
        let e = find(&t.0, "NA1_4000001310").unwrap();
        let err = set_kept(&t.0, &e, true, None, 1_000_000).unwrap_err();
        assert!(matches!(&err, KeepError::Exists(m) if m.contains("already exists in Kept")), "{err:?}");
        assert!(e.abs.exists());
        assert_eq!(fs::read_to_string(t.0.join("Kept").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4")).unwrap(), "other");
    }

    #[test]
    fn an_existing_sidecar_at_the_destination_is_never_overwritten() {
        let t = fake_home();
        let kj = t.0.join("Kept").join("2026-11-26 21-17 Rengar (NA1_4000001310).json");
        put(&kj, "precious", 1);
        let e = find(&t.0, "NA1_4000001310").unwrap();
        assert!(matches!(set_kept(&t.0, &e, true, None, 1_000_000), Err(KeepError::Exists(_))));
        assert_eq!(fs::read_to_string(&kj).unwrap(), "precious");
        assert!(e.abs.exists() && e.abs.with_extension("json").exists());
        assert!(!t.0.join("Kept").join("2026-11-26 21-17 Rengar (NA1_4000001310).mp4").exists());
    }

    #[test]
    fn move_file_never_replaces() {
        let t = Tmp::new("mv");
        put(&t.0.join("a.mp4"), "A", 1);
        put(&t.0.join("b.mp4"), "B", 1);
        assert!(matches!(move_file(&t.0.join("a.mp4"), &t.0.join("b.mp4")), Err(KeepError::Exists(_))));
        assert_eq!(fs::read_to_string(t.0.join("b.mp4")).unwrap(), "B");
        assert!(t.0.join("a.mp4").exists());
        move_file(&t.0.join("a.mp4"), &t.0.join("c.mp4")).unwrap();
        assert!(!t.0.join("a.mp4").exists() && t.0.join("c.mp4").exists());
    }
}
