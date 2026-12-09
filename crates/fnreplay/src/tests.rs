//! Tests on small synthetic replays built here (no real data). Tests on real files are #[ignore]d and need
//! `FNREPLAY_DIR` (folder of .replay files) and `FNREPLAY_LOG` (client log with the UserId line).
use super::*;
use crate::aes::Aes256;
use std::path::Path;

const KEY: [u8; 32] = *b"0123456789abcdef0123456789abcdef";
const ME: &str = "c0ffee00c0ffee00c0ffee00c0ffee00";
const OTHER: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1";
const OTHER2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb2";

fn fstr(s: &str) -> Vec<u8> {
    let mut v = ((s.len() + 1) as i32).to_le_bytes().to_vec();
    v.extend_from_slice(s.as_bytes());
    v.push(0);
    v
}

fn chunk(ty: u32, data: &[u8]) -> Vec<u8> {
    let mut v = ty.to_le_bytes().to_vec();
    v.extend_from_slice(&(data.len() as i32).to_le_bytes());
    v.extend_from_slice(data);
    v
}

fn pkcs7_encrypt(data: &[u8]) -> Vec<u8> {
    let aes = Aes256::new(&KEY);
    let pad = 16 - data.len() % 16;
    let mut d = data.to_vec();
    d.extend(std::iter::repeat(pad as u8).take(pad));
    for c in d.chunks_exact_mut(16) {
        let mut b = [0u8; 16];
        b.copy_from_slice(c);
        aes.encrypt_block(&mut b);
        c.copy_from_slice(&b);
    }
    d
}

fn event_chunk(group: &str, metadata: &str, t_ms: u32, payload: &[u8]) -> Vec<u8> {
    let enc = pkcs7_encrypt(payload);
    let mut d = fstr("evt");
    d.extend(fstr(group));
    d.extend(fstr(metadata));
    d.extend_from_slice(&t_ms.to_le_bytes());
    d.extend_from_slice(&t_ms.to_le_bytes());
    d.extend_from_slice(&(enc.len() as i32).to_le_bytes());
    d.extend(enc);
    chunk(3, &d)
}

fn hex16(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn player(id: &str) -> Vec<u8> {
    if id.is_empty() {
        return vec![0x03];
    }
    let mut v = vec![0x11, 16];
    v.extend(hex16(id));
    v
}

fn elim_payload(victim: &str, killer: &str, gun: u8, knocked: bool) -> Vec<u8> {
    let mut v = 10i32.to_le_bytes().to_vec();
    v.push(4);
    v.extend(std::iter::repeat(0u8).take(160));
    v.extend(player(victim));
    v.extend(player(killer));
    v.push(gun);
    v.extend_from_slice(&(knocked as u32).to_le_bytes());
    v.extend_from_slice(&[0, 0, 0, 0]);
    v
}

fn stats_payload(assists: u32, elims: u32) -> Vec<u8> {
    let mut v = 0u32.to_le_bytes().to_vec();
    v.extend_from_slice(&0.5f32.to_le_bytes());
    v.extend_from_slice(&assists.to_le_bytes());
    v.extend_from_slice(&elims.to_le_bytes());
    v.extend(std::iter::repeat(0u8).take(32));
    v
}

fn header_chunk() -> Vec<u8> {
    let mut d = 0x2CF5_A13Du32.to_le_bytes().to_vec();
    d.extend_from_slice(&19u32.to_le_bytes()); // network version
    d.extend_from_slice(&4u32.to_le_bytes()); // custom versions
    d.extend(std::iter::repeat(1u8).take(80));
    d.extend_from_slice(&0x1234u32.to_le_bytes()); // checksum
    d.extend_from_slice(&45u32.to_le_bytes()); // engine net
    d.extend_from_slice(&0u32.to_le_bytes()); // game proto
    d.extend(std::iter::repeat(7u8).take(16)); // guid
    for v in [6u16, 0, 0] {
        d.extend_from_slice(&v.to_le_bytes());
    }
    d.extend_from_slice(&61084164u32.to_le_bytes());
    d.extend(fstr("++Fortnite+Release-44.00"));
    d.extend(std::iter::repeat(0u8).take(40)); // rest of the header, never read
    chunk(0, &d)
}

fn meta(length_ms: u32, live: bool, encrypted: bool) -> Vec<u8> {
    let mut v = 0x1CA2_E27Fu32.to_le_bytes().to_vec();
    v.extend_from_slice(&7u32.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes());
    v.extend(std::iter::repeat(9u8).take(20));
    v.extend_from_slice(&length_ms.to_le_bytes());
    v.extend_from_slice(&0xdeadbeefu32.to_le_bytes());
    v.extend_from_slice(&61084164u32.to_le_bytes());
    // FString UTF-16 "Unsaved Replay"
    let name: Vec<u16> = "Unsaved Replay\0".encode_utf16().collect();
    v.extend_from_slice(&(-(name.len() as i32)).to_le_bytes());
    for u in name {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v.extend_from_slice(&(live as u32).to_le_bytes());
    // 2026-12-07 20:57:50.726 as .NET ticks
    let ms: i64 = 1796677070726;
    let ticks = ms * 10_000 + 621_355_968_000_000_000;
    v.extend_from_slice(&ticks.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes()); // compressed
    v.extend_from_slice(&(encrypted as u32).to_le_bytes());
    v.extend_from_slice(&32u32.to_le_bytes());
    v.extend_from_slice(&KEY);
    v
}

/// A small match: ME knocks and kills OTHER, OTHER2 knocks ME, ME dies; unrelated elim; stats; placement.
fn sample() -> Vec<u8> {
    let mut f = meta(660_278, false, true);
    f.extend(header_chunk());
    f.extend(chunk(1, &[0xAB; 300])); // replay data: never decoded
    f.extend(event_chunk("playerElim", "versionedEvent", 76_132, &elim_payload(OTHER, ME, 3, true)));
    f.extend(event_chunk("playerElim", "versionedEvent", 90_000, &elim_payload(OTHER2, OTHER, 4, false)));
    f.extend(event_chunk("playerElim", "versionedEvent", 96_523, &elim_payload(OTHER, ME, 3, false)));
    f.extend(chunk(2, &[0xCD; 100])); // checkpoint
    f.extend(event_chunk("playerElim", "versionedEvent", 500_000, &elim_payload(ME, OTHER2, 17, true)));
    f.extend(event_chunk("playerElim", "versionedEvent", 600_000, &elim_payload(ME, "", 0, false)));
    f.extend(event_chunk("AthenaReplayBrowserEvents", "AthenaMatchStats", 600_000, &stats_payload(1, 2)));
    f.extend(event_chunk("AthenaReplayBrowserEvents", "AthenaMatchTeamStats", 600_000, &[0, 0, 0, 0, 8, 0, 0, 0, 100, 0, 0, 0]));
    f
}

#[test]
fn reads_synthetic_match() {
    let i = read_replay_bytes(&sample(), Some(ME)).unwrap();
    let k: Vec<(f64, Kind)> = i.events.iter().map(|e| (e.t_s, e.kind)).collect();
    assert_eq!(
        k,
        vec![(76.132, Kind::Knock), (96.523, Kind::Kill), (500.0, Kind::Knocked), (600.0, Kind::Death)]
    );
    assert_eq!(i.events[0].weapon.as_deref(), Some("Shotgun"));
    assert_eq!(i.events[2].weapon.as_deref(), Some("type17"));
    assert_eq!(i.events[3].weapon, None);
    assert_eq!(i.stats_elims, Some(2));
    // knock + finish by me = ONE credit, on the Kill event
    assert_eq!(i.credited_elims, 1);
    assert_eq!(i.events.iter().map(|e| e.credited).collect::<Vec<_>>(), vec![false, true, false, false]);
    assert_eq!(i.placement, Some(8));
    assert_eq!(i.length_s, 660.278);
    assert_eq!(i.started_utc_ms, Some(1796677070726));
    assert_eq!(i.start_utc_ms_with_offset(-5 * 3600), Some(1796677070726 + 5 * 3600 * 1000));
    assert_eq!(i.version, "++Fortnite+Release-44.00 cl61084164 net45");
}

const A: &str = "a0000000000000000000000000000001";
const B: &str = "b0000000000000000000000000000002";
const C: &str = "c0000000000000000000000000000003";
const MATE: &str = "d0000000000000000000000000000004";

/// Build a replay from (t_ms, victim, killer, knocked) tuples and return (kinds+credit, credited_elims).
fn credit_of(evs: &[(u32, &str, &str, bool)]) -> (Vec<(u32, Kind, bool)>, u32) {
    let mut f = meta(1_000_000, false, true);
    f.extend(header_chunk());
    for (t, v, k, kn) in evs {
        f.extend(event_chunk("playerElim", "versionedEvent", *t, &elim_payload(v, k, 4, *kn)));
    }
    let i = read_replay_bytes(&f, Some(ME)).unwrap();
    (i.events.iter().map(|e| ((e.t_s * 1000.0).round() as u32, e.kind, e.credited)).collect(), i.credited_elims)
}

#[test]
fn credit_my_knock_finished_by_teammate_goes_to_my_knock_event() {
    let (ev, n) = credit_of(&[(1000, A, ME, true), (9000, A, MATE, false)]);
    assert_eq!((ev, n), (vec![(1000, Kind::Knock, true)], 1));
}

#[test]
fn credit_my_knock_then_my_finish_counts_once_on_the_kill() {
    let (ev, n) = credit_of(&[(1000, A, ME, true), (5000, A, ME, false)]);
    assert_eq!((ev, n), (vec![(1000, Kind::Knock, false), (5000, Kind::Kill, true)], 1));
}

#[test]
fn credit_outright_kill_without_knock_is_mine() {
    let (ev, n) = credit_of(&[(2000, A, ME, false)]);
    assert_eq!((ev, n), (vec![(2000, Kind::Kill, true)], 1));
}

#[test]
fn credit_finishing_someone_elses_knock_is_not_mine() {
    let (ev, n) = credit_of(&[(1000, A, MATE, true), (4000, A, ME, false)]);
    assert_eq!((ev, n), (vec![(4000, Kind::Kill, false)], 0));
}

#[test]
fn credit_unfinished_knock_is_not_credited() {
    let (ev, n) = credit_of(&[(1000, A, ME, true)]);
    assert_eq!((ev, n), (vec![(1000, Kind::Knock, false)], 0));
}

#[test]
fn credit_goes_to_the_last_knocker_after_a_revive() {
    // B knocked by an enemy, revived, knocked by me, finished by a third party: mine (last knock rule)
    let (ev, n) = credit_of(&[(1000, B, C, true), (6000, B, ME, true), (9000, B, C, false)]);
    assert_eq!((ev, n), (vec![(6000, Kind::Knock, true)], 1));
    // knocked by me, revived, knocked by an enemy, finished by me: theirs
    let (ev, n) = credit_of(&[(1000, B, ME, true), (6000, B, C, true), (9000, B, ME, false)]);
    assert_eq!((ev, n), (vec![(1000, Kind::Knock, false), (9000, Kind::Kill, false)], 0));
}

#[test]
fn credit_a_respawned_victim_is_a_new_life() {
    // A eliminated by me (outright), reboots, knocked + finished by me again: two credits
    let (_, n) = credit_of(&[(1000, A, ME, false), (50000, A, ME, true), (52000, A, ME, false)]);
    assert_eq!(n, 2);
}

#[test]
fn credit_my_own_death_and_knocked_are_never_credited() {
    let (ev, n) = credit_of(&[(1000, ME, A, true), (3000, ME, A, false), (4000, B, C, false)]);
    assert_eq!((ev, n), (vec![(1000, Kind::Knocked, false), (3000, Kind::Death, false)], 0));
}

#[test]
fn me_is_case_and_dash_insensitive_and_required() {
    let upper = ME.to_uppercase();
    let dashed = format!("{}-{}-{}-{}-{}", &ME[..8], &ME[8..12], &ME[12..16], &ME[16..20], &ME[20..]);
    for m in [upper.as_str(), dashed.as_str()] {
        assert_eq!(read_replay_bytes(&sample(), Some(m)).unwrap().events.len(), 4);
    }
    assert!(matches!(read_replay_bytes(&sample(), None), Err(Error::NoLocalPlayer(_))));
    assert!(read_replay_bytes(&sample(), Some("nothex")).is_err());
    // an id that is not in the match gives no events, not an error
    assert_eq!(read_replay_bytes(&sample(), Some(OTHER2)).unwrap().events.len(), 2);
    assert!(read_replay_bytes(&sample(), Some("00000000000000000000000000000000")).unwrap().events.is_empty());
}

#[test]
fn unencrypted_replay_works() {
    // same file with IsEncrypted = 0 and plain payloads is handled by the meta flag
    let mut f = meta(1000, false, false);
    f.extend(header_chunk());
    let p = elim_payload(OTHER, ME, 4, false);
    let mut d = fstr("e");
    d.extend(fstr("playerElim"));
    d.extend(fstr("versionedEvent"));
    d.extend_from_slice(&5000u32.to_le_bytes());
    d.extend_from_slice(&5000u32.to_le_bytes());
    d.extend_from_slice(&(p.len() as i32).to_le_bytes());
    d.extend(p);
    f.extend(chunk(3, &d));
    let i = read_replay_bytes(&f, Some(ME)).unwrap();
    assert_eq!(i.events.len(), 1);
    assert_eq!(i.events[0].kind, Kind::Kill);
}

#[test]
fn zero_byte_and_tiny_files_err() {
    assert!(read_replay_bytes(&[], Some(ME)).is_err());
    assert!(read_replay_bytes(&[0x7f], Some(ME)).is_err());
    assert!(read_replay_bytes(&[0u8; 64], Some(ME)).is_err());
    let dir = std::env::temp_dir().join(format!("fnreplay-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("empty.replay");
    std::fs::write(&p, b"").unwrap();
    assert!(read_replay(&p, Some(ME)).is_err());
    assert!(read_replay(&dir.join("missing.replay"), Some(ME)).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn live_replay_is_refused() {
    let mut f = meta(1000, true, false);
    f.extend(header_chunk());
    assert!(matches!(read_replay_bytes(&f, Some(ME)), Err(Error::Format(m)) if m.contains("IsLive")));
}

#[test]
fn every_truncation_errs_or_is_a_clean_prefix_never_panics() {
    let f = sample();
    let mut ok_prefixes = 0;
    for n in 0..f.len() {
        // must not panic; a cut that lands exactly between two chunks is a valid (shorter) file
        if read_replay_bytes(&f[..n], Some(ME)).is_ok() {
            ok_prefixes += 1;
        }
    }
    // only the chunk boundaries after the header chunk can be valid prefixes
    assert!(ok_prefixes <= 10, "{ok_prefixes}");
    // cutting inside the last chunk is an error
    assert!(read_replay_bytes(&f[..f.len() - 1], Some(ME)).is_err());
    assert!(read_replay_bytes(&f[..f.len() - 9], Some(ME)).is_err());
}

#[test]
fn flipped_structural_bytes_err_and_no_flip_panics() {
    let f = sample();
    let flip = |i: usize| {
        let mut g = f.clone();
        g[i] ^= 0xFF;
        read_replay_bytes(&g, Some(ME))
    };
    assert!(flip(0).is_err(), "file magic");
    assert!(flip(4).is_err(), "file version");
    // header chunk magic: right after the meta
    let meta_len = meta(0, false, true).len();
    assert!(flip(meta_len + 8).is_err(), "network magic");
    // chunk size of the header chunk made huge / negative
    assert!(flip(meta_len + 7).is_err(), "chunk size sign");
    // the first event chunk: its padding (last byte of the encrypted payload) breaks PKCS7
    let first_event = meta_len + chunk(0, &vec![0u8; header_chunk().len() - 8]).len() + 8 + 300;
    let first_event_end = first_event + 8 + u32::from_le_bytes(f[first_event + 4..first_event + 8].try_into().unwrap()) as usize;
    assert!(flip(first_event_end - 1).is_err(), "event padding");
    // flip every single byte once: never panics (Ok is allowed for bytes inside data we do not interpret)
    let mut errs = 0;
    for i in 0..f.len() {
        if flip(i).is_err() {
            errs += 1;
        }
    }
    assert!(errs > 100, "{errs}");
}

#[test]
fn unknown_layout_is_an_error_not_a_guess() {
    // elim with an unknown player type byte
    let mut p = elim_payload(OTHER, ME, 4, false);
    p[165] = 0x42;
    let mut f = meta(1000, false, true);
    f.extend(header_chunk());
    f.extend(event_chunk("playerElim", "versionedEvent", 1, &p));
    assert!(read_replay_bytes(&f, Some(ME)).is_err());
    // elim event version 2
    let mut p = elim_payload(OTHER, ME, 4, false);
    p[0] = 2;
    let mut f = meta(1000, false, true);
    f.extend(header_chunk());
    f.extend(event_chunk("playerElim", "versionedEvent", 1, &p));
    assert!(read_replay_bytes(&f, Some(ME)).is_err());
    // knocked flag not 0/1
    let mut p = elim_payload(OTHER, ME, 4, false);
    let n = p.len();
    p[n - 8] = 7;
    let mut f = meta(1000, false, true);
    f.extend(header_chunk());
    f.extend(event_chunk("playerElim", "versionedEvent", 1, &p));
    assert!(read_replay_bytes(&f, Some(ME)).is_err());
}

#[test]
fn account_id_from_log_line() {
    let t = "x\n[2026.12.08-01.49.41:836][628]LogOnlineAccount: Display: [process_user_login] Successfully logged in user. UserId=[C0FFEE00C0FFEE00C0FFEE00C0FFEE00] DisplayName=[<name>]\n";
    assert_eq!(account_id_from_log(t).as_deref(), Some(ME));
    assert_eq!(account_id_from_log("UserId=[short]"), None);
    assert_eq!(account_id_from_log("nothing"), None);
}

#[test]
fn aes_key_wrong_length_is_err() {
    let mut f = meta(1000, false, true);
    // shorten the key: the meta then declares a 31-byte key
    let at = f.len() - 36;
    f[at..at + 4].copy_from_slice(&31u32.to_le_bytes());
    f.truncate(f.len() - 1);
    f.extend(header_chunk());
    assert!(read_replay_bytes(&f, Some(ME)).is_err());
}

// ---- real files (private): FNREPLAY_DIR + FNREPLAY_LOG, run with --ignored ----

#[test]
#[ignore]
fn real_files_print_scrubbed_summary() {
    let dir = std::env::var("FNREPLAY_DIR").expect("FNREPLAY_DIR");
    let log = std::fs::read_to_string(std::env::var("FNREPLAY_LOG").expect("FNREPLAY_LOG")).unwrap();
    let me = account_id_from_log(&log).expect("UserId line");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    for f in files.iter().filter(|f| f.extension().map_or(false, |e| e == "replay")) {
        let i = read_replay(f, Some(&me)).unwrap();
        let n = |k| i.events.iter().filter(|e| e.kind == k).count();
        // the credit rule must reproduce the game's own count on every real replay
        assert_eq!(Some(i.credited_elims), i.stats_elims, "credit rule vs stats event");
        println!(
            "{} len={:.1}s kills={} knocks={} deaths={} stats_elims={:?} credited={} placement={:?}",
            f.file_name().unwrap().to_string_lossy(),
            i.length_s,
            n(Kind::Kill),
            n(Kind::Knock),
            n(Kind::Death),
            i.stats_elims,
            i.credited_elims,
            i.placement
        );
        assert!(!i.events.is_empty());
    }
}

#[test]
#[ignore]
fn real_file_byte_flips_never_panic() {
    let dir = std::env::var("FNREPLAY_DIR").expect("FNREPLAY_DIR");
    let mut files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    files.sort();
    let src = std::fs::read(&files[2]).unwrap();
    let me = "00000000000000000000000000000000";
    let mut x = 0x2545F4914F6CDD1Du64;
    for _ in 0..300 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let mut g = src.clone();
        let i = (x as usize) % g.len();
        g[i] ^= 1 << (x % 8);
        let _ = read_replay_bytes(&g, Some(me)); // Ok or Err, never a panic
    }
    // and a truncated copy through the file API
    let p = Path::new(&dir).join("..").join("fnreplay-trunc.tmp");
    std::fs::write(&p, &src[..src.len() / 2]).unwrap();
    assert!(read_replay(&p, Some(me)).is_err());
    std::fs::remove_file(&p).ok();
}
