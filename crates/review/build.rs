// Copies ../../ui/review into OUT_DIR/ui (without the screenshot folder and helper scripts) so include_dir! embeds only
// the app. The UI is owned by the ui builder; this only reads it.
use std::path::Path;
use std::{env, fs, io};

fn copy(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for e in fs::read_dir(src)? {
        let e = e?;
        let name = e.file_name();
        let n = name.to_string_lossy();
        if n == "shots" || n == "audit" || n == "devserver.py" || n.ends_with(".md") || n.ends_with(".sh") || n.starts_with('.') {
            continue;
        }
        let (s, d) = (e.path(), dst.join(&name));
        if e.file_type()?.is_dir() {
            copy(&s, &d)?;
        } else {
            fs::copy(&s, &d)?;
        }
    }
    Ok(())
}

fn main() {
    let manifest = env::var("CARGO_MANIFEST_DIR").unwrap();
    let src = Path::new(&manifest).join("../../ui/review");
    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("ui");
    let _ = fs::remove_dir_all(&out);
    copy(&src, &out).expect("copy ui/review");
    println!("cargo:rerun-if-changed=../../ui/review");
    println!("cargo:rerun-if-changed=build.rs");
}
