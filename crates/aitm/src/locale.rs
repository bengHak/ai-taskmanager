use std::{
    fs, io,
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

pub const LOCALE_ENV: &str = "AITM_LOCALE";
const LOCALE_FILE: &str = "locale";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Locale {
    #[default]
    Ko,
    En,
}

impl Locale {
    pub const ALL: [Self; 2] = [Self::Ko, Self::En];

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower == "en"
            || lower == "english"
            || lower.starts_with("en_")
            || lower.starts_with("en-")
        {
            Some(Self::En)
        } else if lower == "ko"
            || lower == "korean"
            || lower.starts_with("ko_")
            || lower.starts_with("ko-")
        {
            Some(Self::Ko)
        } else {
            None
        }
    }

    pub const fn code(self) -> &'static str {
        match self {
            Self::Ko => "ko",
            Self::En => "en",
        }
    }

    pub const fn native_label(self) -> &'static str {
        match self {
            Self::Ko => "한국어",
            Self::En => "English",
        }
    }

    #[inline]
    pub const fn is_en(self) -> bool {
        matches!(self, Self::En)
    }

    #[inline]
    pub fn pick<T>(self, ko: T, en: T) -> T {
        match self {
            Self::Ko => ko,
            Self::En => en,
        }
    }

    fn to_u8(self) -> u8 {
        match self {
            Self::Ko => 1,
            Self::En => 2,
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Ko),
            2 => Some(Self::En),
            _ => None,
        }
    }
}

static OVERRIDE: AtomicU8 = AtomicU8::new(0);
static STARTUP_DEFAULT: OnceLock<Locale> = OnceLock::new();

pub fn resolve(env_value: Option<&str>, persisted_value: Option<&str>) -> Locale {
    env_value
        .and_then(Locale::parse)
        .or_else(|| persisted_value.and_then(Locale::parse))
        .unwrap_or(Locale::Ko)
}

pub fn load_persisted_in(dir: &Path) -> Option<Locale> {
    let raw = fs::read_to_string(dir.join(LOCALE_FILE)).ok()?;
    Locale::parse(&raw)
}

pub fn save_persisted_in(dir: &Path, locale: Locale) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(dir.join(LOCALE_FILE), format!("{}\n", locale.code()))
}

pub fn env_override() -> Option<Locale> {
    std::env::var(LOCALE_ENV)
        .ok()
        .as_deref()
        .and_then(Locale::parse)
}

fn startup_locale() -> Locale {
    *STARTUP_DEFAULT.get_or_init(|| {
        let env_val = std::env::var(LOCALE_ENV).ok();
        let persisted = crate::ipc::dir()
            .ok()
            .and_then(|dir| fs::read_to_string(dir.join(LOCALE_FILE)).ok());
        resolve(env_val.as_deref(), persisted.as_deref())
    })
}

#[inline]
pub fn current() -> Locale {
    if let Some(locale) = Locale::from_u8(OVERRIDE.load(Ordering::Relaxed)) {
        return locale;
    }
    startup_locale()
}

/// Persists the chosen locale into AITM's data directory and updates the
/// running process immediately.
pub fn save_and_apply(locale: Locale) -> io::Result<()> {
    let dir = crate::ipc::dir().map_err(io::Error::other)?;
    save_persisted_in(&dir, locale)?;
    OVERRIDE.store(locale.to_u8(), Ordering::Relaxed);
    Ok(())
}

#[inline]
pub fn t(ko: &'static str, en: &'static str) -> &'static str {
    current().pick(ko, en)
}

#[cfg(test)]
mod tests {
    use super::{Locale, load_persisted_in, resolve, save_persisted_in};

    #[test]
    fn parses_korean_and_english_locale_codes() {
        assert_eq!(Locale::parse("en"), Some(Locale::En));
        assert_eq!(Locale::parse("EN"), Some(Locale::En));
        assert_eq!(Locale::parse("en_US"), Some(Locale::En));
        assert_eq!(Locale::parse("en-US.UTF-8"), Some(Locale::En));
        assert_eq!(Locale::parse("english"), Some(Locale::En));
        assert_eq!(Locale::parse("ko"), Some(Locale::Ko));
        assert_eq!(Locale::parse("ko_KR"), Some(Locale::Ko));
        assert_eq!(Locale::parse("ko-KR"), Some(Locale::Ko));
        assert_eq!(Locale::parse("korean"), Some(Locale::Ko));
        assert_eq!(Locale::parse(""), None);
        assert_eq!(Locale::parse("   "), None);
        assert_eq!(Locale::parse("fr"), None);
    }

    #[test]
    fn resolve_prefers_env_then_persisted_and_defaults_to_korean() {
        assert_eq!(resolve(None, None), Locale::Ko);
        assert_eq!(resolve(None, Some("en")), Locale::En);
        assert_eq!(resolve(Some("en"), Some("ko")), Locale::En);
        assert_eq!(resolve(Some("ko"), Some("en")), Locale::Ko);
        assert_eq!(resolve(Some("invalid"), Some("en")), Locale::En);
        assert_eq!(resolve(Some("invalid"), None), Locale::Ko);
    }

    #[test]
    fn persisted_locale_round_trips_on_disk() {
        let dir = std::env::temp_dir().join(format!("aitm-locale-test-{}", uuid::Uuid::new_v4()));
        assert_eq!(load_persisted_in(&dir), None);
        save_persisted_in(&dir, Locale::En).unwrap();
        assert_eq!(load_persisted_in(&dir), Some(Locale::En));
        save_persisted_in(&dir, Locale::Ko).unwrap();
        assert_eq!(load_persisted_in(&dir), Some(Locale::Ko));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
