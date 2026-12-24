//! Lists the files of the React build (`frontend/dist`) so that they are
//! embedded in the binary. A debug build works without them; a release build
//! refuses to, so a shipped server always carries the app.

use std::{env, fs, io, path::Path, path::PathBuf};

fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            collect(&entry.path(), &format!("{name}/"), files)?;
        } else {
            files.push((name, entry.path()));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let dist = manifest.join("../../frontend/dist");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    if dist.join("index.html").is_file() {
        collect(&dist, "", &mut files)?;
        files.sort();
    } else {
        assert!(
            env::var("PROFILE").as_deref() != Ok("release"),
            "frontend/dist is missing: run ./scripts/build-frontend.sh first"
        );
    }

    let mut code = String::from("static APP_FILES: &[(&str, &[u8])] = &[\n");
    for (name, path) in &files {
        let path = path.to_string_lossy();
        code.push_str(&format!("    ({name:?}, include_bytes!({path:?})),\n"));
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var("OUT_DIR").expect("set by cargo"));
    fs::write(out.join("app_files.rs"), code)
}
