use std::{
    cell::Cell,
    fs, io,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

pub const LOCALE_ENV: &str = "AITM_LOCALE";
const LOCALE_FILE: &str = "locale";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum Locale {
    #[default]
    En = 0,
    Ko = 1,
    Ja = 2,
    ZhCn = 3,
    ZhTw = 4,
    Es = 5,
    De = 6,
    Fr = 7,
}

impl Locale {
    pub const ALL: [Self; 8] = [
        Self::En,
        Self::Ko,
        Self::Ja,
        Self::ZhCn,
        Self::ZhTw,
        Self::Es,
        Self::De,
        Self::Fr,
    ];

    pub const COUNT: usize = Self::ALL.len();

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Strip POSIX encoding (e.g. ".UTF-8") and modifier (e.g. "@euro").
        let stripped = trimmed.split(['.', '@']).next().unwrap_or("").trim();
        if stripped.is_empty() {
            return None;
        }
        let normalized = stripped.to_ascii_lowercase().replace('_', "-");
        let parts: Vec<&str> = normalized.split('-').filter(|s| !s.is_empty()).collect();
        let primary = *parts.first()?;
        let rest = &parts[1..];
        match primary {
            "en" | "english" => Some(Self::En),
            "ko" | "korean" => Some(Self::Ko),
            "ja" | "jp" | "japanese" => Some(Self::Ja),
            "es" | "spanish" => Some(Self::Es),
            "de" | "german" => Some(Self::De),
            "fr" | "french" => Some(Self::Fr),
            "zh" | "chinese" => {
                // Explicit script subtags take precedence over region subtags
                // (e.g., zh-Hant-SG -> ZhTw, zh-Hans-HK -> ZhCn).
                if rest.contains(&"hans") {
                    Some(Self::ZhCn)
                } else if rest.contains(&"hant")
                    || rest.iter().any(|s| matches!(*s, "tw" | "hk" | "mo"))
                {
                    Some(Self::ZhTw)
                } else {
                    Some(Self::ZhCn)
                }
            }
            _ => None,
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Ko => "ko",
            Self::Ja => "ja",
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::Es => "es",
            Self::De => "de",
            Self::Fr => "fr",
        }
    }

    pub const fn native_label(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Ko => "한국어",
            Self::Ja => "日本語",
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::Es => "Español",
            Self::De => "Deutsch",
            Self::Fr => "Français",
        }
    }

    #[inline]
    pub const fn is_en(self) -> bool {
        matches!(self, Self::En)
    }

    #[inline]
    pub const fn is_cjk(self) -> bool {
        matches!(self, Self::Ko | Self::Ja | Self::ZhCn | Self::ZhTw)
    }

    /// CLDR cardinal plural category `one` across our 8 supported languages:
    /// - `en`, `es`, `de`: singular when `n == 1`
    /// - `fr`: singular when `n <= 1` (`0 session`, `1 session`, `2 sessions`)
    /// - `ko`, `ja`, `zh-CN`, `zh-TW`: invariable (`other` only)
    #[inline]
    pub const fn is_singular(self, n: usize) -> bool {
        match self {
            Self::En | Self::Es | Self::De => n == 1,
            Self::Fr => n <= 1,
            Self::Ko | Self::Ja | Self::ZhCn | Self::ZhTw => false,
        }
    }

    /// Temporary compatibility bridge for deferred bilingual modules (e.g. `doctor.rs`):
    /// returns `ko` only for `Locale::Ko`, and `en` for all other 7 locales so Korean
    /// never leaks into non-Korean locales.
    #[inline]
    pub fn pick<T>(self, ko: T, en: T) -> T {
        match self {
            Self::Ko => ko,
            _ => en,
        }
    }

    const fn to_u8(self) -> u8 {
        (self as u8) + 1
    }

    const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::En),
            2 => Some(Self::Ko),
            3 => Some(Self::Ja),
            4 => Some(Self::ZhCn),
            5 => Some(Self::ZhTw),
            6 => Some(Self::Es),
            7 => Some(Self::De),
            8 => Some(Self::Fr),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalePreference {
    #[default]
    Auto,
    Explicit(Locale),
}

impl LocalePreference {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if matches!(lower.as_str(), "auto" | "system") {
            return Some(Self::Auto);
        }
        Locale::parse(trimmed).map(Self::Explicit)
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Explicit(locale) => locale.code(),
        }
    }

    pub fn resolve_with(self, os_locales: &[String]) -> Locale {
        match self {
            Self::Explicit(locale) => locale,
            Self::Auto => detect_from_list(os_locales).unwrap_or(Locale::En),
        }
    }

    const fn to_u8(self) -> u8 {
        match self {
            Self::Auto => 255,
            Self::Explicit(locale) => locale.to_u8(),
        }
    }

    const fn from_u8(value: u8) -> Option<Self> {
        if value == 255 {
            Some(Self::Auto)
        } else if let Some(locale) = Locale::from_u8(value) {
            Some(Self::Explicit(locale))
        } else {
            None
        }
    }
}

static OVERRIDE: AtomicU8 = AtomicU8::new(0);
static PREF_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static STARTUP_DEFAULT: OnceLock<(LocalePreference, Locale)> = OnceLock::new();

thread_local! {
    static THREAD_OVERRIDE: Cell<Option<Locale>> = const { Cell::new(None) };
}

/// Temporarily overrides `current()` on the calling thread only (safe for parallel tests).
pub fn with_thread_locale<R>(locale: Locale, f: impl FnOnce() -> R) -> R {
    struct Guard(Option<Locale>);
    impl Drop for Guard {
        fn drop(&mut self) {
            THREAD_OVERRIDE.with(|cell| cell.set(self.0));
        }
    }
    let prev = THREAD_OVERRIDE.with(|cell| cell.replace(Some(locale)));
    let _guard = Guard(prev);
    f()
}

pub fn detect_from_list<S: AsRef<str>>(os_locales: &[S]) -> Option<Locale> {
    os_locales
        .iter()
        .find_map(|tag| Locale::parse(tag.as_ref()))
}

pub fn os_preferred_languages() -> Vec<String> {
    let mut out = platform_preferred_languages();
    if out.is_empty() {
        out = env_preferred_languages();
    }
    out
}

#[cfg(target_os = "macos")]
fn platform_preferred_languages() -> Vec<String> {
    use std::ffi::{CStr, c_char, c_void};

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(the_array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    let mut result = Vec::new();
    // SAFETY: CoreFoundation C APIs; array is owned via Copy rule and released before returning.
    unsafe {
        let array = CFLocaleCopyPreferredLanguages();
        if array.is_null() {
            return result;
        }
        let count = CFArrayGetCount(array);
        let mut buf = [0i8; 128];
        for idx in 0..count {
            let item = CFArrayGetValueAtIndex(array, idx);
            if item.is_null() {
                continue;
            }
            if CFStringGetCString(
                item,
                buf.as_mut_ptr(),
                buf.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            ) != 0
                && let Ok(s) = CStr::from_ptr(buf.as_ptr()).to_str()
            {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    result.push(trimmed.to_owned());
                }
            }
        }
        CFRelease(array);
    }
    result
}

#[cfg(windows)]
fn platform_preferred_languages() -> Vec<String> {
    const MUI_LANGUAGE_NAME: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserPreferredUILanguages(
            dw_flags: u32,
            pul_num_languages: *mut u32,
            pwsz_languages_buffer: *mut u16,
            pcch_languages_buffer: *mut u32,
        ) -> i32;
    }

    let mut num_languages: u32 = 0;
    let mut buf_len: u32 = 0;
    // SAFETY: Standard Win32 two-call buffer-size query pattern.
    unsafe {
        if GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut num_languages,
            std::ptr::null_mut(),
            &mut buf_len,
        ) == 0
            || buf_len == 0
        {
            return Vec::new();
        }
        let mut buf = vec![0u16; buf_len as usize];
        if GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut num_languages,
            buf.as_mut_ptr(),
            &mut buf_len,
        ) == 0
        {
            return Vec::new();
        }
        buf.split(|&ch| ch == 0)
            .filter(|slice| !slice.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn platform_preferred_languages() -> Vec<String> {
    Vec::new()
}

fn env_preferred_languages() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(langs) = std::env::var("LANGUAGE") {
        for part in langs.split(':') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

pub fn resolve_with_os<S: AsRef<str>>(
    env_value: Option<&str>,
    persisted_value: Option<&str>,
    os_locales: &[S],
) -> Locale {
    if let Some(pref) = env_value.and_then(LocalePreference::parse) {
        return match pref {
            LocalePreference::Explicit(loc) => loc,
            LocalePreference::Auto => detect_from_list(os_locales).unwrap_or(Locale::En),
        };
    }
    if let Some(pref) = persisted_value.and_then(LocalePreference::parse) {
        return match pref {
            LocalePreference::Explicit(loc) => loc,
            LocalePreference::Auto => detect_from_list(os_locales).unwrap_or(Locale::En),
        };
    }
    detect_from_list(os_locales).unwrap_or(Locale::En)
}

pub fn resolve(env_value: Option<&str>, persisted_value: Option<&str>) -> Locale {
    resolve_with_os::<&str>(env_value, persisted_value, &[])
}

pub fn load_preference_in(dir: &Path) -> Option<LocalePreference> {
    let raw = fs::read_to_string(dir.join(LOCALE_FILE)).ok()?;
    LocalePreference::parse(&raw)
}

pub fn load_persisted_in(dir: &Path) -> Option<Locale> {
    match load_preference_in(dir)? {
        LocalePreference::Explicit(locale) => Some(locale),
        LocalePreference::Auto => None,
    }
}

pub fn save_preference_in(dir: &Path, pref: LocalePreference) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(LOCALE_FILE), format!("{}\n", pref.code()))
}

pub fn save_persisted_in(dir: &Path, locale: Locale) -> io::Result<()> {
    save_preference_in(dir, LocalePreference::Explicit(locale))
}

pub fn env_override() -> Option<Locale> {
    std::env::var(LOCALE_ENV)
        .ok()
        .as_deref()
        .and_then(Locale::parse)
}

fn startup_state() -> (LocalePreference, Locale) {
    *STARTUP_DEFAULT.get_or_init(|| {
        let env_val = std::env::var(LOCALE_ENV).ok();
        let persisted = crate::ipc::dir()
            .ok()
            .and_then(|dir| fs::read_to_string(dir.join(LOCALE_FILE)).ok());
        let os = os_preferred_languages();
        let pref = env_val
            .as_deref()
            .and_then(LocalePreference::parse)
            .or_else(|| persisted.as_deref().and_then(LocalePreference::parse))
            .unwrap_or(LocalePreference::Auto);
        let resolved = resolve_with_os(env_val.as_deref(), persisted.as_deref(), &os);
        (pref, resolved)
    })
}

#[inline]
pub fn current() -> Locale {
    if let Some(locale) = THREAD_OVERRIDE.with(Cell::get) {
        return locale;
    }
    if let Some(locale) = Locale::from_u8(OVERRIDE.load(Ordering::Relaxed)) {
        return locale;
    }
    startup_state().1
}

#[inline]
pub fn current_preference() -> LocalePreference {
    if let Some(pref) = LocalePreference::from_u8(PREF_OVERRIDE.load(Ordering::Relaxed)) {
        return pref;
    }
    startup_state().0
}

/// Persists the chosen locale preference (`Auto` or explicit `Locale`) into AITM's data
/// directory and updates the running process immediately.
pub fn save_and_apply_preference(pref: LocalePreference) -> io::Result<Locale> {
    let dir = crate::ipc::dir().map_err(io::Error::other)?;
    save_preference_in(&dir, pref)?;
    let resolved = pref.resolve_with(&os_preferred_languages());
    PREF_OVERRIDE.store(pref.to_u8(), Ordering::Relaxed);
    OVERRIDE.store(resolved.to_u8(), Ordering::Relaxed);
    Ok(resolved)
}

/// Persists the chosen explicit locale into AITM's data directory and updates the
/// running process immediately.
pub fn save_and_apply(locale: Locale) -> io::Result<()> {
    save_and_apply_preference(LocalePreference::Explicit(locale)).map(|_| ())
}

#[inline]
pub fn t(ko: &'static str, en: &'static str) -> &'static str {
    current().pick(ko, en)
}

pub fn format_template(template: &str, args: &[(&str, &str)]) -> String {
    fn push_unescaped_close(out: &mut String, s: &str) {
        let mut rest = s;
        while let Some(pos) = rest.find("}}") {
            out.push_str(&rest[..pos]);
            out.push('}');
            rest = &rest[pos + 2..];
        }
        out.push_str(rest);
    }

    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        push_unescaped_close(&mut out, &rest[..open]);
        let after_open = &rest[open + 1..];
        if let Some(after_escaped) = after_open.strip_prefix('{') {
            out.push('{');
            rest = after_escaped;
            continue;
        }
        if let Some(close) = after_open.find('}') {
            let key = &after_open[..close];
            if let Some((_, val)) = args.iter().find(|(k, _)| *k == key) {
                out.push_str(val);
            } else {
                out.push('{');
                out.push_str(key);
                out.push('}');
            }
            rest = &after_open[close + 1..];
        } else {
            out.push('{');
            rest = after_open;
        }
    }
    push_unescaped_close(&mut out, rest);
    out
}

include!(concat!(env!("OUT_DIR"), "/core_i18n.rs"));

#[cfg(test)]
mod tests {
    use super::{
        CORE_MISSING_ENTRIES, CoreMsg, Locale, LocalePreference, core_tr_for, detect_from_list,
        format_template, load_persisted_in, load_preference_in, resolve, resolve_with_os,
        save_persisted_in, save_preference_in,
    };

    fn contains_hangul(s: &str) -> bool {
        s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
    }

    fn contains_kana(s: &str) -> bool {
        s.chars().any(|c| {
            ('\u{3040}'..='\u{309F}').contains(&c) || ('\u{30A0}'..='\u{30FF}').contains(&c)
        })
    }

    #[test]
    fn parses_all_eight_bcp47_locale_tags_and_chinese_scripts() {
        assert_eq!(Locale::parse("en"), Some(Locale::En));
        assert_eq!(Locale::parse("EN"), Some(Locale::En));
        assert_eq!(Locale::parse("en_US"), Some(Locale::En));
        assert_eq!(Locale::parse("en-GB.UTF-8"), Some(Locale::En));
        assert_eq!(Locale::parse("english"), Some(Locale::En));

        assert_eq!(Locale::parse("ko"), Some(Locale::Ko));
        assert_eq!(Locale::parse("ko_KR"), Some(Locale::Ko));
        assert_eq!(Locale::parse("ko-KR"), Some(Locale::Ko));
        assert_eq!(Locale::parse("korean"), Some(Locale::Ko));

        assert_eq!(Locale::parse("ja"), Some(Locale::Ja));
        assert_eq!(Locale::parse("ja-JP"), Some(Locale::Ja));
        assert_eq!(Locale::parse("ja_JP.UTF-8"), Some(Locale::Ja));

        // Simplified Chinese variants
        for tag in [
            "zh",
            "zh-CN",
            "zh_CN",
            "zh-Hans",
            "zh-Hans-CN",
            "zh-SG",
            "zh-Hans-HK",
        ] {
            assert_eq!(Locale::parse(tag), Some(Locale::ZhCn), "tag={tag}");
        }
        // Traditional Chinese variants
        for tag in [
            "zh-TW",
            "zh_TW.UTF-8",
            "zh-Hant",
            "zh-Hant-TW",
            "zh-HK",
            "zh-MO",
            "zh-Hant-SG",
        ] {
            assert_eq!(Locale::parse(tag), Some(Locale::ZhTw), "tag={tag}");
        }

        for tag in ["es", "es-ES", "es-419", "es-MX"] {
            assert_eq!(Locale::parse(tag), Some(Locale::Es), "tag={tag}");
        }
        for tag in ["de", "de-DE", "de-AT", "de_DE@euro"] {
            assert_eq!(Locale::parse(tag), Some(Locale::De), "tag={tag}");
        }
        for tag in ["fr", "fr-FR", "fr-CA", "fr_CH"] {
            assert_eq!(Locale::parse(tag), Some(Locale::Fr), "tag={tag}");
        }

        for unsupported in ["", "   ", "pt-BR", "ru-RU", "it-IT", "nl-NL", "C", "POSIX"] {
            assert_eq!(Locale::parse(unsupported), None, "tag={unsupported}");
        }
    }

    #[test]
    fn resolve_honors_env_then_persisted_then_os_list_then_english_fallback() {
        // Without OS locales, defaults to English
        assert_eq!(resolve(None, None), Locale::En);
        assert_eq!(resolve(None, Some("ko")), Locale::Ko);
        assert_eq!(resolve(Some("ja"), Some("ko")), Locale::Ja);
        assert_eq!(resolve(Some("invalid"), Some("fr")), Locale::Fr);
        assert_eq!(resolve(Some("invalid"), None), Locale::En);

        // OS preferred list walking
        let os = vec!["nl-NL".to_owned(), "de-DE".to_owned(), "en-US".to_owned()];
        assert_eq!(detect_from_list(&os), Some(Locale::De));
        assert_eq!(resolve_with_os(None, None, &os), Locale::De);
        assert_eq!(resolve_with_os(None, Some("auto"), &os), Locale::De);
        assert_eq!(resolve_with_os(None, Some("system"), &os), Locale::De);
        assert_eq!(resolve_with_os(None, Some("zh-TW"), &os), Locale::ZhTw);
        assert_eq!(
            resolve_with_os(Some("auto"), Some("zh-TW"), &os),
            Locale::De
        );
        assert_eq!(resolve_with_os(Some("ja"), Some("zh-TW"), &os), Locale::Ja);

        // Unsupported OS list falls back to English
        let unsupported = vec!["it-IT".to_owned(), "pl-PL".to_owned()];
        assert_eq!(resolve_with_os(None, None, &unsupported), Locale::En);
    }

    #[test]
    fn cldr_plurals_and_cjk_helpers_match_all_eight_languages() {
        for loc in [Locale::En, Locale::Es, Locale::De] {
            assert!(!loc.is_cjk());
            assert!(!loc.is_singular(0), "{loc:?} n=0");
            assert!(loc.is_singular(1), "{loc:?} n=1");
            assert!(!loc.is_singular(2), "{loc:?} n=2");
            assert!(!loc.is_singular(5), "{loc:?} n=5");
        }
        // French treats 0 and 1 as singular
        assert!(!Locale::Fr.is_cjk());
        assert!(Locale::Fr.is_singular(0));
        assert!(Locale::Fr.is_singular(1));
        assert!(!Locale::Fr.is_singular(2));
        assert!(!Locale::Fr.is_singular(5));

        for loc in [Locale::Ko, Locale::Ja, Locale::ZhCn, Locale::ZhTw] {
            assert!(loc.is_cjk());
            for n in [0, 1, 2, 5] {
                assert!(!loc.is_singular(n), "{loc:?} n={n}");
            }
        }
    }

    #[test]
    fn compatibility_pick_returns_ko_only_for_korean_and_en_for_all_others() {
        assert_eq!(Locale::Ko.pick("한글", "English"), "한글");
        for loc in Locale::ALL.into_iter().filter(|&l| l != Locale::Ko) {
            assert_eq!(loc.pick("한글", "English"), "English", "{loc:?}");
        }
    }

    #[test]
    fn persisted_locale_and_auto_preference_round_trip_on_disk() {
        let dir = std::env::temp_dir().join(format!("aitm-locale-test-{}", uuid::Uuid::new_v4()));
        assert_eq!(load_preference_in(&dir), None);
        assert_eq!(load_persisted_in(&dir), None);

        save_preference_in(&dir, LocalePreference::Auto).unwrap();
        assert_eq!(load_preference_in(&dir), Some(LocalePreference::Auto));
        assert_eq!(load_persisted_in(&dir), None);

        for loc in Locale::ALL {
            save_persisted_in(&dir, loc).unwrap();
            assert_eq!(
                load_preference_in(&dir),
                Some(LocalePreference::Explicit(loc))
            );
            assert_eq!(load_persisted_in(&dir), Some(loc));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_template_replaces_named_placeholders_and_unescapes_braces() {
        assert_eq!(
            format_template(
                "Hello {name} ({count})",
                &[("name", "AITM"), ("count", "3")]
            ),
            "Hello AITM (3)"
        );
        assert_eq!(
            format_template("{{literal}} {x}", &[("x", "ok")]),
            "{literal} ok"
        );
    }

    #[test]
    fn core_catalog_is_complete_and_linguistically_valid_for_all_eight_locales() {
        assert!(
            CORE_MISSING_ENTRIES.is_empty(),
            "Missing core translations: {CORE_MISSING_ENTRIES:?}"
        );
        let mut zh_diffs = 0usize;
        let mut ja_kana_count = 0usize;
        for &msg in CoreMsg::ALL {
            for loc in Locale::ALL {
                let text = core_tr_for(loc, msg);
                assert!(
                    !text.trim().is_empty(),
                    "Empty core key {:?} for {loc:?}",
                    msg.key()
                );
                if loc != Locale::Ko {
                    assert!(
                        !contains_hangul(text),
                        "Unexpected Hangul in {loc:?} key {:?}: {text}",
                        msg.key()
                    );
                }
            }
            if core_tr_for(Locale::ZhCn, msg) != core_tr_for(Locale::ZhTw, msg) {
                zh_diffs += 1;
            }
            if contains_kana(core_tr_for(Locale::Ja, msg)) {
                ja_kana_count += 1;
            }
        }
        assert!(
            zh_diffs >= CoreMsg::ALL.len() / 2,
            "zh-CN and zh-TW must be authentically distinct ({zh_diffs}/{})",
            CoreMsg::ALL.len()
        );
        assert!(
            ja_kana_count >= CoreMsg::ALL.len() / 2,
            "ja catalog should contain natural Kana ({ja_kana_count}/{})",
            CoreMsg::ALL.len()
        );
    }

    #[test]
    fn thread_locale_override_nests_and_recovers_on_panic() {
        let baseline = super::current();
        super::with_thread_locale(Locale::Ja, || {
            assert_eq!(super::current(), Locale::Ja);
            let panicked = std::panic::catch_unwind(|| {
                super::with_thread_locale(Locale::Fr, || {
                    assert_eq!(super::current(), Locale::Fr);
                    panic!("simulated failure");
                });
            });
            assert!(panicked.is_err());
            assert_eq!(super::current(), Locale::Ja);
        });
        assert_eq!(super::current(), baseline);
    }
}
