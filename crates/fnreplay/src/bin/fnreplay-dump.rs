//! Debug tool: one line per event of the local player, scrubbed (no names, no ids).
//!   fnreplay-dump <file.replay> <me>
//! `<me>` is the 32-hex Epic account id, or the path of a Fortnite client log to take it from.
use std::path::Path;

fn main() {
    let mut a = std::env::args().skip(1);
    let (Some(file), Some(me)) = (a.next(), a.next()) else {
        eprintln!("usage: fnreplay-dump <file.replay> <32-hex account id | path of FortniteGame.log>");
        std::process::exit(2);
    };
    let me = if Path::new(&me).is_file() {
        let t = std::fs::read(&me).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
        match rift_fnreplay::account_id_from_log(&t) {
            Some(id) => id,
            None => {
                eprintln!("no UserId=[...] line in that log");
                std::process::exit(2);
            }
        }
    } else {
        me
    };
    let t0 = std::time::Instant::now();
    let res = rift_fnreplay::read_replay(Path::new(&file), Some(&me));
    if std::env::var_os("FNREPLAY_RSS").is_some() {
        // Linux only: peak resident set of this process (the log, if read, is included: pass the id to exclude it).
        let hwm = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|s| s.lines().find(|l| l.starts_with("VmHWM")).map(str::to_owned))
            .unwrap_or_default();
        eprintln!("read_replay took {:?}; {}", t0.elapsed(), hwm);
    }
    match res {
        Ok(i) => {
            println!(
                "version={} length_s={:.3} started_ms={:?} placement={:?} stats_elims={:?} credited_elims={}",
                i.version, i.length_s, i.started_utc_ms, i.placement, i.stats_elims, i.credited_elims
            );
            for e in &i.events {
                println!("{:9.3} {:?} {}{}", e.t_s, e.kind, e.weapon.as_deref().unwrap_or("-"), if e.credited { " CREDITED" } else { "" });
            }
            let n = |k| i.events.iter().filter(|e| e.kind == k).count();
            println!(
                "kills={} knocks={} deaths={} knocked={}",
                n(rift_fnreplay::Kind::Kill),
                n(rift_fnreplay::Kind::Knock),
                n(rift_fnreplay::Kind::Death),
                n(rift_fnreplay::Kind::Knocked)
            );
        }
        Err(e) => {
            println!("ERR {e}");
            std::process::exit(1);
        }
    }
}
