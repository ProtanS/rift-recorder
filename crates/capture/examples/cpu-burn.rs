//! cpu-burn: busy loops on N threads at the process's priority (default Normal) for S seconds, like a busy game.
//!   cpu-burn --seconds S [--threads N]     (default threads = logical cores - 1)
//! Test tool for the recorder priority experiments. Docs: rift-recorder.html#build
fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1)).cloned()
}
fn main() {
    let secs: f64 = arg("--seconds").and_then(|s| s.parse().ok()).unwrap_or(30.0);
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    let n: usize = arg("--threads").and_then(|s| s.parse().ok()).unwrap_or(cores.saturating_sub(1).max(1));
    let end = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
    println!("cpu-burn: {n} threads of {cores} logical cores for {secs} s");
    let hs: Vec<_> = (0..n)
        .map(|_| {
            std::thread::spawn(move || {
                let mut x = 1u64;
                while std::time::Instant::now() < end {
                    for _ in 0..100_000 {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    }
                    std::hint::black_box(x);
                }
            })
        })
        .collect();
    for h in hs {
        let _ = h.join();
    }
}
