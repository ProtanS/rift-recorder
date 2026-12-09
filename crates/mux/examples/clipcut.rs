//! Manual tool for the clip cutter: `clipcut SRC.mp4 DST.mp4 START END [mix|all|N]` cuts, prints the result and the time.
//! `clipcut --estimate SRC START END [audio]` prints the estimate only. Used to time and measure real recordings.
use rift_mux::clip::{cut, estimate_info, AudioPick};
use std::path::Path;
use std::time::Instant;

fn pick(s: Option<&String>) -> AudioPick {
    match s.map(|s| s.as_str()) {
        None | Some("mix") => AudioPick::Mix,
        Some("all") => AudioPick::All,
        Some(n) => AudioPick::Track(n.parse().expect("audio: mix, all or a track number")),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let t = Instant::now();
    if a.first().map(|s| s.as_str()) == Some("--estimate") {
        let r = estimate_info(Path::new(&a[1]), a[2].parse().unwrap(), a[3].parse().unwrap(), pick(a.get(4)));
        println!("{r:?} in {:.3} s", t.elapsed().as_secs_f64());
        return;
    }
    let r = cut(Path::new(&a[0]), Path::new(&a[1]), a[2].parse().unwrap(), a[3].parse().unwrap(), pick(a.get(4)));
    match r {
        Ok(i) => println!("OK {i:?} in {:.3} s", t.elapsed().as_secs_f64()),
        Err(e) => {
            println!("ERR {:?}: {e} after {:.3} s", e.kind(), t.elapsed().as_secs_f64());
            std::process::exit(1);
        }
    }
}
