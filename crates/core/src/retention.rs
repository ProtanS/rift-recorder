//! Disk caps (recorder.py original_videos() 661, prune_originals() 671, prune_unranked() 693, prune_review() 712).
//! Caps are passed in bytes so tests never need 200 GB. `dry_run` returns what would be deleted and changes nothing.
//! Deletes oldest first by modification time (ties by path). A file that is in `keep` is never deleted.
use crate::config::{Paths, UNRANKED_KEEP};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// recorder.py KEEP_HELP with the real Kept folder and count, written as CRLF like Python does on Windows.
pub fn keep_help(kept: &Path, newest: usize) -> String {
    format!(
        "Unranked games (ARAM, normals, Arena, ...) land here. Only the newest {newest} videos are kept;\nolder ones are deleted automatically after each new unranked game.\n\nTo keep one forever: move it into  {}  (nothing there is ever deleted).\n",
        kept.display()
    )
}

/// Directory entries; a missing directory is empty, any other error is returned.
fn entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    match fs::read_dir(dir) {
        Ok(rd) => rd.map(|e| e.map(|e| e.path())).collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Glob "*.mp4" (case-insensitive, as on Windows), files only.
fn is_mp4(p: &Path) -> bool {
    p.extension().map_or(false, |e| e.eq_ignore_ascii_case("mp4")) && p.is_file()
}

fn mp4s_in(dir: &Path) -> io::Result<Vec<PathBuf>> {
    Ok(entries(dir)?.into_iter().filter(|p| is_mp4(p)).collect())
}

/// (path, size, mtime) for each file, so caps and sorting need one stat per file.
fn stat_all(paths: Vec<PathBuf>) -> io::Result<Vec<(PathBuf, u64, SystemTime)>> {
    paths
        .into_iter()
        .map(|p| {
            let m = fs::metadata(&p)?;
            Ok((p, m.len(), m.modified()?))
        })
        .collect()
}

/// Ranked originals: .mp4 directly in ORIGINALS and one level down in its champion folders. Kept, Unranked, Fortnite,
/// Clips (the clips Jason cut: never counted, never deleted) and every dot-folder (the app's `.recording`, where finalised files wait for their move) are not part of it.
pub fn original_videos(paths: &Paths) -> io::Result<Vec<PathBuf>> {
    let mut vids = mp4s_in(&paths.originals)?;
    let kept = paths.kept();
    let unranked = paths.unranked();
    let fortnite = paths.fortnite();
    let clips = paths.clips();
    for d in entries(&paths.originals)? {
        let hidden = d.file_name().map_or(false, |n| n.to_string_lossy().starts_with('.'));
        let is_clips = d.file_name().map_or(false, |n| n.to_string_lossy().eq_ignore_ascii_case(crate::config::CLIPS_DIR_NAME));
        if d.is_dir() && d != kept && d != unranked && d != fortnite && d != clips && !is_clips && !hidden {
            vids.extend(mp4s_in(&d)?);
        }
    }
    Ok(vids)
}

fn remove(path: &Path, dry_run: bool) -> io::Result<()> {
    if dry_run {
        Ok(())
    } else {
        fs::remove_file(path)
    }
}

/// Keep ORIGINALS under `cap_bytes`, oldest first. The total counts every original; only files not in `keep`
/// (the queue's src/original paths) can be deleted. Returns the deleted paths.
pub fn prune_originals(
    paths: &Paths,
    keep: &HashSet<PathBuf>,
    cap_bytes: u64,
    dry_run: bool,
) -> io::Result<Vec<PathBuf>> {
    let every = stat_all(original_videos(paths)?)?;
    let mut total: u64 = every.iter().map(|(_, size, _)| size).sum();
    let mut candidates: Vec<_> = every.into_iter().filter(|(p, _, _)| !keep.contains(p)).collect();
    candidates.sort_by(|a, b| (a.2, &a.0).cmp(&(b.2, &b.0)));

    let mut deleted = Vec::new();
    for (old, size, _) in candidates {
        if total <= cap_bytes {
            break;
        }
        remove(&old, dry_run)?;
        total -= size;
        deleted.push(old);
    }
    Ok(deleted)
}

/// Keep the Fortnite folder under `cap_bytes`, oldest first (its own cap, apart from the League one). Kept is not
/// inside it, so nothing the user moved to Kept is touched. A file in `keep` is never deleted; a deleted video takes its
/// .json sidecar with it.
pub fn prune_fortnite(paths: &Paths, keep: &HashSet<PathBuf>, cap_bytes: u64, dry_run: bool) -> io::Result<Vec<PathBuf>> {
    let every = stat_all(mp4s_in(&paths.fortnite())?)?;
    let mut total: u64 = every.iter().map(|(_, size, _)| size).sum();
    let mut candidates: Vec<_> = every.into_iter().filter(|(p, _, _)| !keep.contains(p)).collect();
    candidates.sort_by(|a, b| (a.2, &a.0).cmp(&(b.2, &b.0)));
    let mut deleted = Vec::new();
    for (old, size, _) in candidates {
        if total <= cap_bytes {
            break;
        }
        remove(&old, dry_run)?;
        if !dry_run {
            let _ = fs::remove_file(old.with_extension("json"));
        }
        total -= size;
        deleted.push(old);
    }
    Ok(deleted)
}

/// Unranked folder keeps only the newest UNRANKED_KEEP videos. Also creates Kept and the help file if missing
/// (not in dry run). A file in `keep` is skipped, and a file that can't be deleted (open in a player) is skipped too.
pub fn prune_unranked(paths: &Paths, keep: &HashSet<PathBuf>, dry_run: bool) -> io::Result<Vec<PathBuf>> {
    prune_unranked_keep(paths, keep, UNRANKED_KEEP, dry_run)
}

/// `prune_unranked` with the number of newest videos to keep given (settings `recording.unrankedKeep`).
pub fn prune_unranked_keep(paths: &Paths, keep: &HashSet<PathBuf>, newest: usize, dry_run: bool) -> io::Result<Vec<PathBuf>> {
    if !dry_run {
        fs::create_dir_all(paths.kept())?;
        fs::create_dir_all(paths.unranked())?;
        let help = paths.unranked().join("HOW TO KEEP A VIDEO.txt");
        if !help.exists() {
            fs::write(&help, keep_help(&paths.kept(), newest).replace('\n', "\r\n"))?;
        }
    }
    let mut vids = stat_all(mp4s_in(&paths.unranked())?)?;
    vids.sort_by(|a, b| (b.2, &b.0).cmp(&(a.2, &a.0)));

    let mut deleted = Vec::new();
    for (old, _, _) in vids.into_iter().skip(newest) {
        if keep.contains(&old) {
            continue;
        }
        if remove(&old, dry_run).is_ok() {
            deleted.push(old);
        }
    }
    Ok(deleted)
}

/// Review folder under `cap_bytes`, oldest first. Deleting a copy also deletes its .json sidecar.
pub fn prune_review(paths: &Paths, cap_bytes: u64, dry_run: bool) -> io::Result<Vec<PathBuf>> {
    let mut vids = stat_all(mp4s_in(&paths.review)?)?;
    vids.sort_by(|a, b| (a.2, &a.0).cmp(&(b.2, &b.0)));
    let mut total: u64 = vids.iter().map(|(_, size, _)| size).sum();

    let mut deleted = Vec::new();
    for (old, size, _) in vids {
        if total <= cap_bytes {
            break;
        }
        remove(&old, dry_run)?;
        let json = old.with_extension("json");
        if !dry_run {
            match fs::remove_file(&json) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        total -= size;
        deleted.push(old);
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{file_at, TempDir};
    use std::time::{Duration, UNIX_EPOCH};

    fn set(paths: &[PathBuf]) -> HashSet<PathBuf> {
        paths.iter().cloned().collect()
    }

    fn exists(p: &Path) -> bool {
        p.exists()
    }

    #[test]
    fn originals_oldest_first_across_flat_and_champion_folders() {
        let dir = TempDir::new("orig-order");
        let p = Paths::under(dir.path());
        let a = p.originals.join("Talon").join("a.mp4");
        let b = p.originals.join("flat.mp4");
        let c = p.originals.join("Nidalee").join("c.mp4");
        file_at(&a, 100, 1000);
        file_at(&b, 100, 2000);
        file_at(&c, 100, 3000);
        // total 300, cap 250: only the oldest goes.
        let deleted = prune_originals(&p, &HashSet::new(), 250, false).unwrap();
        assert_eq!(deleted, vec![a.clone()]);
        assert!(!exists(&a));
        assert!(exists(&b) && exists(&c));
    }

    /// Jason's clips live in <home>\\Clips: they are neither counted against the 200 GB cap nor ever deleted by it.
    #[test]
    fn originals_never_count_or_delete_clips() {
        let dir = TempDir::new("orig-clips");
        let p = Paths::under(dir.path());
        let clip = p.clips().join("2026-12-09 20-00 Talon flash.mp4");
        let clip_json = p.clips().join("2026-12-09 20-00 Talon flash.json");
        let other_case = p.originals.join("clips").join("x.mp4");
        let game = p.originals.join("Talon").join("g.mp4");
        file_at(&clip, 1000, 1); // the oldest and the biggest: the first thing a size cap would take
        file_at(&clip_json, 10, 1);
        file_at(&other_case, 1000, 1);
        file_at(&game, 100, 5000);
        assert_eq!(original_videos(&p).unwrap(), vec![game.clone()]);
        let deleted = prune_originals(&p, &HashSet::new(), 50, false).unwrap();
        assert_eq!(deleted, vec![game.clone()], "only the game goes, and the clips' size is not counted");
        assert!(exists(&clip) && exists(&clip_json) && exists(&other_case));
        assert!(prune_originals(&p, &HashSet::new(), 0, false).unwrap().is_empty());
        assert!(exists(&clip) && exists(&clip_json));
    }

    #[test]
    fn originals_deletes_until_under_cap() {
        let dir = TempDir::new("orig-until");
        let p = Paths::under(dir.path());
        let a = p.originals.join("a.mp4");
        let b = p.originals.join("b.mp4");
        let c = p.originals.join("c.mp4");
        file_at(&a, 100, 1);
        file_at(&b, 100, 2);
        file_at(&c, 100, 3);
        let deleted = prune_originals(&p, &HashSet::new(), 150, false).unwrap();
        assert_eq!(deleted, vec![a, b]);
        assert!(exists(&c));
    }

    #[test]
    fn league_caps_never_count_or_delete_the_fortnite_folder() {
        let dir = TempDir::new("orig-fortnite");
        let p = Paths::under(dir.path());
        let f = p.fortnite().join("2026-12-08 20-00 Fortnite.mp4");
        let a = p.originals.join("Talon").join("a.mp4");
        file_at(&f, 500, 1); // oldest of all
        file_at(&a, 100, 2);
        assert_eq!(original_videos(&p).unwrap(), vec![a.clone()]);
        let deleted = prune_originals(&p, &HashSet::new(), 50, false).unwrap();
        assert_eq!(deleted, vec![a]);
        assert!(exists(&f), "the League cap leaves Fortnite alone");
        prune_unranked_keep(&p, &HashSet::new(), 0, false).unwrap();
        assert!(exists(&f), "unrankedKeep leaves Fortnite alone");
    }

    #[test]
    fn fortnite_cap_oldest_first_with_sidecar_and_never_kept() {
        let dir = TempDir::new("fortnite-cap");
        let p = Paths::under(dir.path());
        let a = p.fortnite().join("a.mp4");
        let b = p.fortnite().join("b.mp4");
        let c = p.fortnite().join("c.mp4");
        let kept = p.kept().join("old.mp4");
        let talon = p.originals.join("Talon").join("t.mp4");
        file_at(&a, 100, 1);
        file_at(&b, 100, 2);
        file_at(&c, 100, 3);
        file_at(&kept, 1000, 0);
        file_at(&talon, 1000, 0);
        file_at(&p.fortnite().join("a.json"), 3, 1);
        // over the cap by 150: a and b go, a's sidecar goes with it
        let deleted = prune_fortnite(&p, &HashSet::new(), 150, false).unwrap();
        assert_eq!(deleted, vec![a.clone(), b]);
        assert!(!exists(&a) && !exists(&p.fortnite().join("a.json")));
        assert!(exists(&c) && exists(&kept) && exists(&talon));
        // a queued file is never deleted
        let d = p.fortnite().join("d.mp4");
        file_at(&d, 100, 4);
        let deleted = prune_fortnite(&p, &set(&[c.clone()]), 100, false).unwrap();
        assert_eq!(deleted, vec![d]);
        assert!(exists(&c));
    }

    #[test]
    fn originals_never_touches_kept_or_unranked() {
        let dir = TempDir::new("orig-kept");
        let p = Paths::under(dir.path());
        let kept = p.kept().join("keep.mp4");
        let unranked = p.unranked().join("aram.mp4");
        let ranked = p.originals.join("Talon").join("r.mp4");
        file_at(&kept, 1000, 1);
        file_at(&unranked, 1000, 1);
        file_at(&ranked, 100, 2);
        // Kept and Unranked are not counted, so only the 100-byte ranked file is measured against the 50-byte cap.
        let deleted = prune_originals(&p, &HashSet::new(), 50, false).unwrap();
        assert_eq!(deleted, vec![ranked.clone()]);
        assert!(exists(&kept));
        assert!(exists(&unranked));
    }

    #[test]
    fn originals_never_deletes_a_queued_file() {
        let dir = TempDir::new("orig-queued");
        let p = Paths::under(dir.path());
        let a = p.originals.join("a.mp4");
        let b = p.originals.join("b.mp4");
        let c = p.originals.join("c.mp4");
        file_at(&a, 100, 1);
        file_at(&b, 100, 2);
        file_at(&c, 100, 3);
        let keep = set(&[a.clone()]);
        let deleted = prune_originals(&p, &keep, 150, false).unwrap();
        assert_eq!(deleted, vec![b, c]);
        assert!(exists(&a));
    }

    #[test]
    fn originals_dry_run_changes_nothing() {
        let dir = TempDir::new("orig-dry");
        let p = Paths::under(dir.path());
        let a = p.originals.join("a.mp4");
        let b = p.originals.join("b.mp4");
        file_at(&a, 100, 1);
        file_at(&b, 100, 2);
        let deleted = prune_originals(&p, &HashSet::new(), 100, true).unwrap();
        assert_eq!(deleted, vec![a.clone()]);
        assert!(exists(&a) && exists(&b));
    }

    #[test]
    fn original_videos_lists_only_ranked_mp4() {
        let dir = TempDir::new("orig-list");
        let p = Paths::under(dir.path());
        file_at(&p.originals.join("flat.mp4"), 1, 1);
        file_at(&p.originals.join("Talon").join("t.mp4"), 1, 1);
        file_at(&p.originals.join("Talon").join("notes.txt"), 1, 1);
        file_at(&p.originals.join("Talon").join("deep").join("x.mp4"), 1, 1);
        file_at(&p.kept().join("k.mp4"), 1, 1);
        file_at(&p.unranked().join("u.mp4"), 1, 1);
        file_at(&p.originals.join(".recording").join("finalised-not-moved.mp4"), 1, 1);
        let mut names: Vec<String> = original_videos(&p)
            .unwrap()
            .iter()
            .map(|v| v.strip_prefix(&p.originals).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        names.sort();
        assert_eq!(names, vec!["Talon/t.mp4", "flat.mp4"], "dot-folders such as .recording are not originals");
    }

    #[test]
    fn a_file_waiting_in_the_recording_folder_is_never_pruned() {
        let dir = TempDir::new("orig-dot");
        let p = Paths::under(dir.path());
        let waiting = p.originals.join(".recording").join("w.mp4");
        let old = p.originals.join("Talon").join("old.mp4");
        file_at(&waiting, 100, 1); // the oldest file of all
        file_at(&old, 100, 2);
        let deleted = prune_originals(&p, &HashSet::new(), 50, false).unwrap();
        assert_eq!(deleted, vec![old]);
        assert!(exists(&waiting));
    }

    #[test]
    fn unranked_keeps_exactly_three_newest() {
        let dir = TempDir::new("unranked-three");
        let p = Paths::under(dir.path());
        let files: Vec<PathBuf> = (1..=5).map(|i| p.unranked().join(format!("u{}.mp4", i))).collect();
        for (i, f) in files.iter().enumerate() {
            file_at(f, 10, 1000 + i as u64);
        }
        let deleted = prune_unranked(&p, &HashSet::new(), false).unwrap();
        // Newest first, so the walk deletes u2 then u1 (as Python's reverse sort does).
        assert_eq!(deleted, vec![files[1].clone(), files[0].clone()]);
        assert!(!exists(&files[0]) && !exists(&files[1]));
        assert!(exists(&files[2]) && exists(&files[3]) && exists(&files[4]));
    }

    #[test]
    fn unranked_keep_count_is_a_parameter() {
        let dir = TempDir::new("unranked-n");
        let p = Paths::under(dir.path());
        let files: Vec<PathBuf> = (1..=5).map(|i| p.unranked().join(format!("u{}.mp4", i))).collect();
        for (i, f) in files.iter().enumerate() {
            file_at(f, 10, 1000 + i as u64);
        }
        assert_eq!(prune_unranked_keep(&p, &HashSet::new(), 4, false).unwrap(), vec![files[0].clone()]);
        assert_eq!(prune_unranked_keep(&p, &HashSet::new(), 0, false).unwrap().len(), 4);
        assert!(mp4s_in(&p.unranked()).unwrap().is_empty());
    }

    #[test]
    fn unranked_writes_help_file_and_kept_folder() {
        let dir = TempDir::new("unranked-help");
        let p = Paths::under(dir.path());
        prune_unranked(&p, &HashSet::new(), false).unwrap();
        assert!(p.kept().is_dir());
        let help = fs::read_to_string(p.unranked().join("HOW TO KEEP A VIDEO.txt")).unwrap();
        assert_eq!(help, keep_help(&p.kept(), UNRANKED_KEEP).replace('\n', "\r\n"));
        assert!(help.contains(&p.kept().display().to_string()) && help.contains("newest 3 videos"));
        assert!(help.ends_with("(nothing there is ever deleted).\r\n"));
    }

    #[test]
    fn unranked_skips_queued_file_beyond_the_three() {
        let dir = TempDir::new("unranked-queued");
        let p = Paths::under(dir.path());
        let files: Vec<PathBuf> = (1..=5).map(|i| p.unranked().join(format!("u{}.mp4", i))).collect();
        for (i, f) in files.iter().enumerate() {
            file_at(f, 10, 1000 + i as u64);
        }
        // Newest three are u5, u4, u3. The deletable ones are u2 and u1 (the oldest). u1 is queued, so only u2 goes.
        let keep = set(&[files[0].clone()]);
        let deleted = prune_unranked(&p, &keep, false).unwrap();
        assert_eq!(deleted, vec![files[1].clone()]);
        assert!(exists(&files[0]));
    }

    #[test]
    fn unranked_dry_run_creates_nothing() {
        let dir = TempDir::new("unranked-dry");
        let p = Paths::under(dir.path());
        let files: Vec<PathBuf> = (1..=4).map(|i| p.unranked().join(format!("u{}.mp4", i))).collect();
        for (i, f) in files.iter().enumerate() {
            file_at(f, 10, 1000 + i as u64);
        }
        let deleted = prune_unranked(&p, &HashSet::new(), true).unwrap();
        assert_eq!(deleted, vec![files[0].clone()]);
        assert!(exists(&files[0]));
        assert!(!p.kept().exists());
        assert!(!p.unranked().join("HOW TO KEEP A VIDEO.txt").exists());
    }

    #[test]
    fn review_deletes_oldest_mp4_with_its_json() {
        let dir = TempDir::new("review-pair");
        let p = Paths::under(dir.path());
        let old = p.review.join("NA1_1.mp4");
        let new = p.review.join("NA1_2.mp4");
        file_at(&old, 100, 1);
        file_at(&old.with_extension("json"), 5, 1);
        file_at(&new, 100, 2);
        file_at(&new.with_extension("json"), 5, 2);
        let part = p.review.join("NA1_3.mp4.part");
        file_at(&part, 500, 0);
        let deleted = prune_review(&p, 150, false).unwrap();
        assert_eq!(deleted, vec![old.clone()]);
        assert!(!exists(&old));
        assert!(!exists(&old.with_extension("json")));
        assert!(exists(&new) && exists(&new.with_extension("json")));
        assert!(exists(&part), "partial copies are not counted or deleted");
    }

    #[test]
    fn review_missing_json_is_fine() {
        let dir = TempDir::new("review-nojson");
        let p = Paths::under(dir.path());
        let old = p.review.join("NA1_1.mp4");
        let new = p.review.join("NA1_2.mp4");
        file_at(&old, 100, 1);
        file_at(&new, 100, 2);
        let deleted = prune_review(&p, 100, false).unwrap();
        assert_eq!(deleted, vec![old.clone()]);
        assert!(!exists(&old));
    }

    #[test]
    fn review_dry_run_keeps_files() {
        let dir = TempDir::new("review-dry");
        let p = Paths::under(dir.path());
        let old = p.review.join("NA1_1.mp4");
        file_at(&old, 100, 1);
        file_at(&old.with_extension("json"), 5, 1);
        file_at(&p.review.join("NA1_2.mp4"), 100, 2);
        let deleted = prune_review(&p, 100, true).unwrap();
        assert_eq!(deleted, vec![old.clone()]);
        assert!(exists(&old) && exists(&old.with_extension("json")));
    }

    #[test]
    fn mtime_helper_sets_what_tests_expect() {
        let dir = TempDir::new("mtime-check");
        let f = dir.path().join("x.mp4");
        file_at(&f, 3, 42);
        assert_eq!(fs::metadata(&f).unwrap().modified().unwrap(), UNIX_EPOCH + Duration::from_secs(42));
    }
}
