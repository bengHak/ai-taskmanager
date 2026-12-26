use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::PathBuf,
};

const LOCALES: [&str; 8] = ["en", "ko", "ja", "zh-CN", "zh-TW", "es", "de", "fr"];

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

fn generate_desktop_i18n() {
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

    let mut code = String::with_capacity(512 * 1024);
    code.push_str("#[allow(dead_code)]\n");
    code.push_str("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\n");
    code.push_str("#[repr(usize)]\n");
    code.push_str("pub enum Msg {\n");
    for v in &variants {
        code.push_str(&format!("    {v},\n"));
    }
    code.push_str("}\n\n");

    code.push_str("impl Msg {\n");
    code.push_str("    #[allow(dead_code)]\n");
    code.push_str("    pub const ALL: &'static [Self] = &[\n");
    for v in &variants {
        code.push_str(&format!("        Self::{v},\n"));
    }
    code.push_str("    ];\n\n");
    code.push_str("    #[allow(dead_code)]\n");
    code.push_str("    pub fn key(self) -> &'static str {\n");
    code.push_str("        KEYS[self as usize]\n");
    code.push_str("    }\n");
    code.push_str("}\n\n");

    code.push_str("#[allow(dead_code)]\n");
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

    code.push_str("#[allow(dead_code)]\n");
    code.push_str("pub const DESKTOP_MISSING_ENTRIES: &[(&str, &str)] = &[\n");
    for (loc, key) in &missing_entries {
        code.push_str(&format!("    ({loc:?}, {key:?}),\n"));
    }
    code.push_str("];\n\n");

    code.push_str(
        r#"#[inline]
pub fn tr_for(loc: Locale, msg: Msg) -> &'static str {
    let row = &TABLE[msg as usize];
    let text = row[loc.index()];
    if text.is_empty() { row[0] } else { text }
}

#[inline]
pub fn tr(msg: Msg) -> &'static str {
    tr_for(aitm::locale::current(), msg)
}

#[allow(dead_code)]
pub fn fmt_for(loc: Locale, msg: Msg, args: &[(&str, &str)]) -> String {
    aitm::locale::format_template(tr_for(loc, msg), args)
}

#[allow(dead_code)]
pub fn fmt(msg: Msg, args: &[(&str, &str)]) -> String {
    fmt_for(aitm::locale::current(), msg, args)
}

#[allow(dead_code)]
pub fn plural_for(loc: Locale, one: Msg, other: Msg, count: usize) -> String {
    let count_s = count.to_string();
    let msg = if loc.is_singular(count) { one } else { other };
    fmt_for(loc, msg, &[("count", &count_s)])
}

#[allow(dead_code)]
pub fn plural(one: Msg, other: Msg, count: usize) -> String {
    plural_for(aitm::locale::current(), one, other, count)
}

#[allow(dead_code)]
pub fn plural_with_for(
    loc: Locale,
    one: Msg,
    other: Msg,
    count: usize,
    extra: &[(&str, &str)],
) -> String {
    let count_s = count.to_string();
    let msg = if loc.is_singular(count) { one } else { other };
    let mut args = Vec::with_capacity(extra.len() + 1);
    args.push(("count", count_s.as_str()));
    args.extend_from_slice(extra);
    fmt_for(loc, msg, &args)
}

#[allow(dead_code)]
pub fn plural_with(one: Msg, other: Msg, count: usize, extra: &[(&str, &str)]) -> String {
    plural_with_for(aitm::locale::current(), one, other, count, extra)
}
"#,
    );

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("desktop_i18n.rs"), code).expect("write desktop_i18n.rs");
}

fn main() {
    generate_desktop_i18n();

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let dir = "assets/icon";
        println!("cargo:rerun-if-changed={dir}/AITM.ico");
        println!("cargo:rerun-if-changed={dir}/aitm.rc");
        embed_resource::compile(
            "assets/icon/aitm.rc",
            embed_resource::ParamsIncludeDirs([dir]),
        )
        .manifest_required()
        .expect("compile AITM executable icon");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/macos/top_bar.m");
        println!("cargo:rerun-if-changed=src/macos/attention_hotkey.m");
        println!("cargo:rerun-if-changed=src/macos/background_qa.m");
        cc::Build::new()
            .file("src/macos/top_bar.m")
            .file("src/macos/attention_hotkey.m")
            .file("src/macos/background_qa.m")
            .flag("-fobjc-arc")
            .compile("aitm_top_bar");
        for framework in [
            "AppKit",
            "ApplicationServices",
            "Carbon",
            "CoreGraphics",
            "QuartzCore",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
