use std::{
    fs,
    path::{Path, PathBuf},
};

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            println!("cargo:rerun-if-changed={}", path.display());
            out.push(path);
        }
    }
}

fn fnv1a_update(mut hash: u64, prime: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(prime);
    }
    hash
}

fn main() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=build.rs");

    let mut files = vec![PathBuf::from("Cargo.toml")];
    collect_rs_files(Path::new("src"), &mut files);
    files.sort_by(|a, b| {
        let a_norm = a.to_string_lossy().replace('\\', "/");
        let b_norm = b.to_string_lossy().replace('\\', "/");
        a_norm.cmp(&b_norm)
    });

    // Two independent 64-bit FNV-1a lanes yield a deterministic 128-bit source fingerprint
    // with zero external build dependencies.
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    const P1: u64 = 0x00000100000001b3;
    const P2: u64 = 0x9e3779b185ebca87;

    if let Ok(version) = std::env::var("CARGO_PKG_VERSION") {
        h1 = fnv1a_update(h1, P1, version.as_bytes());
        h2 = fnv1a_update(h2, P2, version.as_bytes());
    }

    for path in files {
        let normalized = path.to_string_lossy().replace('\\', "/");
        h1 = fnv1a_update(h1, P1, normalized.as_bytes());
        h1 = fnv1a_update(h1, P1, &[0]);
        h2 = fnv1a_update(h2, P2, normalized.as_bytes());
        h2 = fnv1a_update(h2, P2, &[0]);
        if let Ok(bytes) = fs::read(&path) {
            for &b in &bytes {
                if b == b'\r' {
                    continue;
                }
                h1 ^= u64::from(b);
                h1 = h1.wrapping_mul(P1);
                h2 ^= u64::from(b);
                h2 = h2.wrapping_mul(P2);
            }
        }
        h1 = fnv1a_update(h1, P1, &[0xff]);
        h2 = fnv1a_update(h2, P2, &[0xff]);
    }

    println!("cargo:rustc-env=AITM_BUILD_ID={h1:016x}{h2:016x}");
}
