//! The swap: copy the new files next to the old ones (phase 1: nothing is changed yet, any failure just cleans up), then rename
//! old -> *.old and new -> name for every file (phase 2, same folder, fast), rolling EVERYTHING back on the first failure.
//! Windows lets a running exe be renamed but not overwritten or deleted, which is why the old one becomes *.old and is deleted
//! by `cleanup_old` at the next start.
use crate::error::{err, Ctx, Error};
use std::path::{Path, PathBuf};

fn rel_path(rel: &str) -> PathBuf {
    rel.split('/').collect()
}

fn with_suffix(p: &Path, s: &str) -> PathBuf {
    let mut o = p.as_os_str().to_owned();
    o.push(s);
    PathBuf::from(o)
}

struct Done {
    dst: PathBuf,
    old: PathBuf,
    had_old: bool,
    moved: bool,
}

/// `files`: relative forward-slash names under `staged` (already validated). Err = nothing changed (rolled back).
pub fn swap_in(install: &Path, staged: &Path, files: &[String]) -> Result<(), Error> {
    swap_in_with(install, staged, files, None)
}

/// `inject_fail_at = Some(n)`: pretend the move of the n-th file fails (tests of the rollback; always None in production).
fn swap_in_with(install: &Path, staged: &Path, files: &[String], inject_fail_at: Option<usize>) -> Result<(), Error> {
    // phase 1: copy to <name>.new, remembering folders we create
    let mut created_dirs: Vec<PathBuf> = vec![];
    let mut news: Vec<(PathBuf, PathBuf)> = vec![]; // (dst, new)
    let cleanup_phase1 = |news: &[(PathBuf, PathBuf)], dirs: &[PathBuf]| {
        for (_, n) in news {
            let _ = std::fs::remove_file(n);
        }
        for d in dirs.iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
    };
    for rel in files {
        let dst = install.join(rel_path(rel));
        let mut missing = vec![];
        let mut p = dst.parent();
        while let Some(d) = p {
            if d == install || d.exists() {
                break;
            }
            missing.push(d.to_path_buf());
            p = d.parent();
        }
        for d in missing.into_iter().rev() {
            if let Err(e) = std::fs::create_dir(&d) {
                cleanup_phase1(&news, &created_dirs);
                return err(format!("create {}: {e}", d.display()));
            }
            created_dirs.push(d);
        }
        let new = with_suffix(&dst, ".new");
        if let Err(e) = std::fs::copy(staged.join(rel_path(rel)), &new) {
            let _ = std::fs::remove_file(&new);
            cleanup_phase1(&news, &created_dirs);
            return err(format!("copy {rel}: {e}"));
        }
        news.push((dst, new));
    }
    // phase 2: swap with a journal
    let mut journal: Vec<Done> = vec![];
    let mut failure: Option<Error> = None;
    for (idx, (dst, new)) in news.iter().enumerate() {
        if inject_fail_at == Some(idx) {
            failure = Some(Error(format!("injected failure at file {idx}")));
            break;
        }
        let old = with_suffix(dst, ".old");
        let had = dst.exists();
        let mut entry = Done { dst: dst.clone(), old: old.clone(), had_old: false, moved: false };
        if had {
            if old.exists() && std::fs::remove_file(&old).is_err() {
                // a stale .old that is still locked (the review window open since the last update): move it out of the way under
                // a unique name; cleanup_old deletes it once its process has exited
                let parked = (1..=99).map(|n| with_suffix(dst, &format!(".{n}.old"))).find(|p| !p.exists());
                let Some(parked) = parked else {
                    failure = Some(Error(format!("too many stale copies of {}", dst.display())));
                    break;
                };
                if let Err(e) = std::fs::rename(&old, &parked) {
                    failure = Some(Error(format!("move stale {} aside: {e}", old.display())));
                    break;
                }
            }
            if let Err(e) = std::fs::rename(dst, &old) {
                failure = Some(Error(format!("move {} aside: {e}", dst.display())));
                break;
            }
            entry.had_old = true;
        }
        journal.push(entry);
        if let Err(e) = std::fs::rename(new, dst) {
            failure = Some(Error(format!("move new {} in: {e}", dst.display())));
            break;
        }
        journal.last_mut().unwrap().moved = true;
    }
    let Some(fail) = failure else { return Ok(()) };
    // rollback, newest first; never stop at the first rollback problem
    let mut problems: Vec<String> = vec![];
    for d in journal.iter().rev() {
        if d.moved {
            if let Err(e) = std::fs::remove_file(&d.dst) {
                problems.push(format!("remove new {}: {e}", d.dst.display()));
                continue; // cannot restore over it
            }
        }
        if d.had_old {
            if let Err(e) = std::fs::rename(&d.old, &d.dst) {
                problems.push(format!("restore {}: {e}", d.dst.display()));
            }
        }
    }
    cleanup_phase1(&news, &created_dirs);
    if problems.is_empty() {
        Err(Error(format!("{} (rolled back, nothing changed)", fail.0)))
    } else {
        Err(Error(format!("{}; ROLLBACK INCOMPLETE: {}", fail.0, problems.join("; "))))
    }
}

/// Files the zip ships at its root: the only names `cleanup_old` will ever touch (a friend may have unpacked into Downloads or
/// the Desktop: their own notes.old must survive). A newer build that ships more files adds them here, and it is the NEW build
/// that runs cleanup at start.
pub const OURS: &[&str] = &["rift-recorder.exe", "rift-review.exe", "WebView2Loader.dll", "README.md", "LICENSE"];

/// Is `name` one of our swap leftovers: `<ours>.old`, `<ours>.<n>.old` (parked stale copies) or `<ours>.new` (a half-made copy)?
fn is_leftover(name: &str) -> bool {
    OURS.iter().any(|base| {
        let Some(rest) = name.strip_prefix(base).and_then(|r| r.strip_prefix('.')) else { return false };
        rest == "old" || rest == "new" || rest.strip_suffix(".old").map_or(false, |n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Delete leftovers of earlier swaps, ONLY directly in `install_dir` (no recursion) and ONLY our exact names (see `OURS`). Best
/// effort: a still-running old exe stays until the next start. Returns how many files went.
pub fn cleanup_old(install_dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(install_dir) else { return 0 };
    let mut n = 0;
    for e in rd.flatten() {
        if !e.file_type().map_or(false, |t| t.is_file()) {
            continue;
        }
        if is_leftover(&e.file_name().to_string_lossy()) && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// All files under `dir` as forward-slash relative names, sorted. Skips the staging marker.
pub fn list_files(dir: &Path) -> Result<Vec<String>, Error> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<String>) -> Result<(), Error> {
        for e in std::fs::read_dir(d).ctx(format!("read {}", d.display()))?.flatten() {
            let p = e.path();
            if e.file_type().map_err(Error::from)?.is_dir() {
                walk(base, &p, out)?;
            } else {
                let rel = p.strip_prefix(base).unwrap().components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect::<Vec<_>>().join("/");
                if rel != crate::MARKER {
                    out.push(rel);
                }
            }
        }
        Ok(())
    }
    let mut out = vec![];
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rift-update-swap-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn names(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        v.sort();
        v
    }
    fn setup(n: &str) -> (PathBuf, PathBuf, Vec<String>) {
        let root = tmp(n);
        let (inst, st) = (root.join("install"), root.join("staged"));
        std::fs::create_dir_all(&inst).unwrap();
        std::fs::create_dir_all(&st).unwrap();
        for f in ["a.exe", "b.exe", "c.dll"] {
            std::fs::write(inst.join(f), format!("old {f}")).unwrap();
            std::fs::write(st.join(f), format!("new {f}")).unwrap();
        }
        std::fs::write(st.join("d.txt"), "brand new").unwrap();
        (inst, st, ["a.exe", "b.exe", "c.dll", "d.txt"].map(String::from).to_vec())
    }

    #[test]
    fn failure_in_the_middle_rolls_everything_back() {
        for at in 0..4 {
            let (inst, st, files) = setup(&format!("rb{at}"));
            let e = swap_in_with(&inst, &st, &files, Some(at)).unwrap_err();
            assert!(e.0.contains("rolled back"), "{e}");
            assert_eq!(names(&inst), ["a.exe", "b.exe", "c.dll"], "fail at {at}: no .old/.new/d.txt left");
            for f in ["a.exe", "b.exe", "c.dll"] {
                assert_eq!(std::fs::read_to_string(inst.join(f)).unwrap(), format!("old {f}"));
            }
            let _ = std::fs::remove_dir_all(inst.parent().unwrap());
        }
    }

    #[test]
    fn nested_files_get_their_folders_and_rollback_removes_them() {
        let (inst, st, mut files) = setup("nest");
        std::fs::create_dir_all(st.join("sub/deep")).unwrap();
        std::fs::write(st.join("sub/deep/x.dat"), "x").unwrap();
        files.push("sub/deep/x.dat".into());
        swap_in(&inst, &st, &files).unwrap();
        assert_eq!(std::fs::read_to_string(inst.join("sub/deep/x.dat")).unwrap(), "x");
        let (inst, st, mut files) = setup("nest2");
        std::fs::create_dir_all(st.join("sub")).unwrap();
        std::fs::write(st.join("sub/x.dat"), "x").unwrap();
        files.push("sub/x.dat".into());
        assert!(swap_in_with(&inst, &st, &files, Some(4)).is_err());
        assert!(!inst.join("sub").exists(), "folders created for the new files are removed again");
    }

    #[test]
    fn a_stale_old_that_cannot_be_deleted_is_parked_under_a_unique_name() {
        let (inst, st, files) = setup("park");
        // a directory in the .old slot cannot be removed with remove_file: stands in for a locked file (the real lock is in the PC test)
        std::fs::create_dir_all(inst.join("b.exe.old/x")).unwrap();
        swap_in(&inst, &st, &files).unwrap();
        assert_eq!(std::fs::read_to_string(inst.join("b.exe")).unwrap(), "new b.exe");
        assert_eq!(std::fs::read_to_string(inst.join("b.exe.old")).unwrap(), "old b.exe");
        assert!(inst.join("b.exe.1.old").is_dir(), "{:?}", names(&inst));
    }

    #[test]
    fn cleanup_touches_only_our_names_directly_in_the_folder() {
        let t = tmp("clean");
        let ours = ["rift-recorder.exe.old", "rift-review.exe.old", "WebView2Loader.dll.old", "rift-review.exe.1.old", "rift-review.exe.42.old", "rift-recorder.exe.new", "README.md.old", "LICENSE.old"];
        let keep = ["rift-recorder.exe", "notes.old", "todo.new", "my.exe.old", "rift-review.exe.1234.old", "rift-review.exe.x.old", "rift-recorder.exe.old.bak", "rift-recorder.exe.OLD2", "xrift-recorder.exe.old", "settings.json"];
        for f in ours.iter().chain(&keep) {
            std::fs::write(t.join(f), "x").unwrap();
        }
        std::fs::create_dir_all(t.join("Videos")).unwrap();
        std::fs::write(t.join("Videos/rift-recorder.exe.old"), "x").unwrap();
        std::fs::write(t.join("Videos/clip.old"), "x").unwrap();
        std::fs::create_dir_all(t.join("rift-review.exe.old.d")).unwrap();
        assert_eq!(cleanup_old(&t), ours.len());
        let mut want: Vec<String> = keep.iter().map(|s| s.to_string()).chain(["Videos".to_string(), "rift-review.exe.old.d".to_string()]).collect();
        want.sort();
        assert_eq!(names(&t), want);
        assert!(t.join("Videos/rift-recorder.exe.old").exists() && t.join("Videos/clip.old").exists(), "no recursion");
    }
}
