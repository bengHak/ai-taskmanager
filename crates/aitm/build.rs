use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
};

const LOCALES: [&str; 8] = ["en", "ko", "ja", "zh-CN", "zh-TW", "es", "de", "fr"];

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            collect_files(&path, ext, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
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

fn parse_json_object(input: &str, file: &str) -> BTreeMap<String, String> {
    let bytes = input.as_bytes();
    let mut i = 0usize;

    let skip_ws = |i: &mut usize| {
        while *i < bytes.len() && matches!(bytes[*i], b' ' | b'\t' | b'\r' | b'\n') {
            *i += 1;
        }
    };

    let parse_hex4 = |i: &mut usize| -> u16 {
        assert!(*i + 4 <= bytes.len(), "{file}: truncated \\u escape");
        let hex = std::str::from_utf8(&bytes[*i..*i + 4])
            .unwrap_or_else(|_| panic!("{file}: invalid utf8 in \\u escape"));
        *i += 4;
        u16::from_str_radix(hex, 16).unwrap_or_else(|_| panic!("{file}: invalid hex in \\u{hex}"))
    };

    let parse_string = |i: &mut usize| -> String {
        skip_ws(i);
        assert!(
            *i < bytes.len() && bytes[*i] == b'"',
            "{file}: expected '\"' at byte {}",
            *i
        );
        *i += 1;
        let mut out = String::new();
        while *i < bytes.len() {
            let b = bytes[*i];
            if b == b'"' {
                *i += 1;
                return out;
            }
            if b == b'\\' {
                *i += 1;
                assert!(*i < bytes.len(), "{file}: truncated escape");
                match bytes[*i] {
                    b'"' => {
                        out.push('"');
                        *i += 1;
                    }
                    b'\\' => {
                        out.push('\\');
                        *i += 1;
                    }
                    b'/' => {
                        out.push('/');
                        *i += 1;
                    }
                    b'b' => {
                        out.push('\u{0008}');
                        *i += 1;
                    }
                    b'f' => {
                        out.push('\u{000c}');
                        *i += 1;
                    }
                    b'n' => {
                        out.push('\n');
                        *i += 1;
                    }
                    b'r' => {
                        out.push('\r');
                        *i += 1;
                    }
                    b't' => {
                        out.push('\t');
                        *i += 1;
                    }
                    b'u' => {
                        *i += 1;
                        let code = parse_hex4(i);
                        if (0xD800..=0xDBFF).contains(&code) {
                            assert!(
                                *i + 2 <= bytes.len()
                                    && bytes[*i] == b'\\'
                                    && bytes[*i + 1] == b'u',
                                "{file}: missing low surrogate"
                            );
                            *i += 2;
                            let low = parse_hex4(i);
                            assert!(
                                (0xDC00..=0xDFFF).contains(&low),
                                "{file}: invalid low surrogate"
                            );
                            let cp = 0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                            out.push(char::from_u32(cp).expect("valid surrogate pair"));
                        } else {
                            out.push(char::from_u32(u32::from(code)).expect("valid BMP char"));
                        }
                    }
                    other => panic!("{file}: unsupported escape \\{}", other as char),
                }
            } else {
                let start = *i;
                let ch = input[start..]
                    .chars()
                    .next()
                    .unwrap_or_else(|| panic!("{file}: invalid UTF-8"));
                out.push(ch);
                *i += ch.len_utf8();
            }
        }
        panic!("{file}: unterminated string literal");
    };

    let mut map = BTreeMap::new();
    skip_ws(&mut i);
    assert!(i < bytes.len() && bytes[i] == b'{', "{file}: expected '{{'");
    i += 1;
    skip_ws(&mut i);
    if i < bytes.len() && bytes[i] == b'}' {
        i += 1;
        skip_ws(&mut i);
        assert_eq!(i, bytes.len(), "{file}: trailing content after '}}'");
        return map;
    }
    loop {
        let key = parse_string(&mut i);
        skip_ws(&mut i);
        assert!(
            i < bytes.len() && bytes[i] == b':',
            "{file}: expected ':' after key {key:?}"
        );
        i += 1;
        let val = parse_string(&mut i);
        assert!(
            map.insert(key.clone(), val).is_none(),
            "{file}: duplicate key {key:?}"
        );
        skip_ws(&mut i);
        assert!(i < bytes.len(), "{file}: unexpected EOF");
        match bytes[i] {
            b',' => {
                i += 1;
                skip_ws(&mut i);
            }
            b'}' => {
                i += 1;
                break;
            }
            other => panic!("{file}: expected ',' or '}}', found '{}'", other as char),
        }
    }
    skip_ws(&mut i);
    assert_eq!(i, bytes.len(), "{file}: trailing content after object");
    map
}

fn extract_placeholders(template: &str, file: &str, key: &str) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        if let Some(escaped) = after.strip_prefix('{') {
            rest = escaped;
            continue;
        }
        let close = after.find('}').unwrap_or_else(|| {
            panic!("{file}: unclosed '{{' placeholder in key {key:?}: {template:?}")
        });
        let name = &after[..close];
        assert!(
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "{file}: invalid placeholder {{{name}}} in key {key:?}"
        );
        set.insert(name.to_owned());
        rest = &after[close + 1..];
    }
    set
}

fn key_to_variant(key: &str) -> String {
    let mut out = String::new();
    for segment in key.split(|c: char| !c.is_ascii_alphanumeric()) {
        if segment.is_empty() {
            continue;
        }
        let mut chars = segment.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    assert!(
        !out.is_empty() && !out.as_bytes()[0].is_ascii_digit(),
        "invalid catalog key {key:?}"
    );
    out
}

fn generate_core_i18n() {
    let mut catalogs: Vec<(&str, BTreeMap<String, String>)> = Vec::with_capacity(LOCALES.len());
    for code in LOCALES {
        let rel = format!("locales/{code}.json");
        println!("cargo:rerun-if-changed={rel}");
        let raw = fs::read_to_string(&rel).unwrap_or_else(|e| panic!("failed to read {rel}: {e}"));
        catalogs.push((code, parse_json_object(&raw, &rel)));
    }

    let en = &catalogs[0].1;
    let keys: Vec<&String> = en.keys().collect();
    let mut variants = Vec::with_capacity(keys.len());
    let mut seen_variants = BTreeSet::new();
    for key in &keys {
        let variant = key_to_variant(key);
        assert!(
            seen_variants.insert(variant.clone()),
            "duplicate enum variant {variant} for key {key:?}"
        );
        variants.push(variant);
    }

    let mut missing_entries: Vec<(&str, &str)> = Vec::new();
    for (code, map) in &catalogs[1..] {
        let rel = format!("locales/{code}.json");
        for k in map.keys() {
            assert!(en.contains_key(k), "{rel}: orphan key {k:?} not in en.json");
        }
        for key in &keys {
            let en_val = &en[*key];
            let en_ph = extract_placeholders(en_val, "locales/en.json", key);
            match map.get(*key) {
                Some(val) if !val.trim().is_empty() => {
                    let loc_ph = extract_placeholders(val, &rel, key);
                    assert_eq!(
                        loc_ph, en_ph,
                        "{rel}: placeholder mismatch for key {key:?} (expected {en_ph:?}, got {loc_ph:?})"
                    );
                }
                _ => {
                    missing_entries.push((code, key.as_str()));
                }
            }
        }
    }

    let mut code = String::with_capacity(64 * 1024);
    code.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n");
    code.push_str("#[repr(usize)]\n");
    code.push_str("pub enum CoreMsg {\n");
    for v in &variants {
        code.push_str(&format!("    {v},\n"));
    }
    code.push_str("}\n\n");

    code.push_str("impl CoreMsg {\n");
    code.push_str("    pub const ALL: &'static [Self] = &[\n");
    for v in &variants {
        code.push_str(&format!("        Self::{v},\n"));
    }
    code.push_str("    ];\n\n");
    code.push_str("    pub fn key(self) -> &'static str {\n");
    code.push_str("        KEYS[self as usize]\n");
    code.push_str("    }\n");
    code.push_str("}\n\n");

    code.push_str(&format!("static KEYS: [&str; {}] = [\n", keys.len()));
    for k in &keys {
        code.push_str(&format!("    {k:?},\n"));
    }
    code.push_str("];\n\n");

    code.push_str(&format!(
        "static TABLE: [[&str; {}]; {}] = [\n",
        LOCALES.len(),
        keys.len()
    ));
    for key in &keys {
        let en_val = &en[*key];
        code.push_str("    [\n");
        for (_, map) in &catalogs {
            let val = map
                .get(*key)
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(en_val);
            code.push_str(&format!("        {val:?},\n"));
        }
        code.push_str("    ],\n");
    }
    code.push_str("];\n\n");

    code.push_str("pub const CORE_MISSING_ENTRIES: &[(&str, &str)] = &[\n");
    for (loc, key) in &missing_entries {
        code.push_str(&format!("    ({loc:?}, {key:?}),\n"));
    }
    code.push_str("];\n\n");

    code.push_str(
        r#"#[inline]
pub fn core_tr_for(loc: Locale, msg: CoreMsg) -> &'static str {
    let row = &TABLE[msg as usize];
    let text = row[loc.index()];
    if text.is_empty() { row[0] } else { text }
}

#[inline]
pub fn core_tr(msg: CoreMsg) -> &'static str {
    core_tr_for(current(), msg)
}

pub fn core_fmt_for(loc: Locale, msg: CoreMsg, args: &[(&str, &str)]) -> String {
    format_template(core_tr_for(loc, msg), args)
}

pub fn core_fmt(msg: CoreMsg, args: &[(&str, &str)]) -> String {
    core_fmt_for(current(), msg, args)
}

pub fn core_plural_for(loc: Locale, one: CoreMsg, other: CoreMsg, count: usize) -> String {
    let count_s = count.to_string();
    let msg = if loc.is_singular(count) { one } else { other };
    core_fmt_for(loc, msg, &[("count", &count_s)])
}

pub fn core_plural(one: CoreMsg, other: CoreMsg, count: usize) -> String {
    core_plural_for(current(), one, other, count)
}
"#,
    );

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("core_i18n.rs"), code).expect("write core_i18n.rs");
}

fn main() {
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
    }

    generate_core_i18n();

    let mut files = vec![PathBuf::from("Cargo.toml")];
    collect_files(Path::new("src"), "rs", &mut files);
    collect_files(Path::new("locales"), "json", &mut files);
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

    if let Ok(version) = env::var("CARGO_PKG_VERSION") {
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
