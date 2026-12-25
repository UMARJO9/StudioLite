//! The language of the interface. Both texts stand side by side where they are used:
//! `tr!("Открыть", "Open")`, and `trf!` for those with values in them.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Lang {
    #[serde(rename = "ru")]
    Russian,
    #[serde(rename = "en")]
    English,
}

#[cfg(not(test))]
mod current {
    use std::sync::atomic::{AtomicBool, Ordering};

    static ENGLISH: AtomicBool = AtomicBool::new(false);

    pub fn set(english: bool) {
        ENGLISH.store(english, Ordering::Relaxed);
    }

    pub fn english() -> bool {
        ENGLISH.load(Ordering::Relaxed)
    }
}

/// Tests run at the same time, and one in English must not change the others.
#[cfg(test)]
mod current {
    use std::cell::Cell;

    thread_local!(static ENGLISH: Cell<bool> = const { Cell::new(false) });

    pub fn set(english: bool) {
        ENGLISH.set(english);
    }

    pub fn english() -> bool {
        ENGLISH.get()
    }
}

pub use current::english;

pub fn set(lang: Lang) {
    current::set(lang == Lang::English);
}

/// The language for a computer whose own one is `locale`, like `ru-RU`.
pub fn of_locale(locale: &str) -> Lang {
    let language = locale.split(['-', '_', '.']).next().unwrap_or_default();
    if language.eq_ignore_ascii_case("ru") {
        Lang::Russian
    } else {
        Lang::English
    }
}

pub fn pick(russian: &'static str, english: &'static str) -> &'static str {
    if self::english() { english } else { russian }
}

/// A text in the language of the interface.
macro_rules! tr {
    ($russian:literal, $english:literal $(,)?) => {
        $crate::text::lang::pick($russian, $english)
    };
}

/// The same with values, as in `format!`.
macro_rules! trf {
    ($russian:literal, $english:literal $(, $($value:tt)*)?) => {
        if $crate::text::lang::english() {
            format!($english $(, $($value)*)?)
        } else {
            format!($russian $(, $($value)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_language() {
        let count = 3;
        let both = || (tr!("Да", "Yes"), trf!("{count} из {}", "{count} of {}", 5));
        assert_eq!(both(), ("Да", "3 из 5".to_string()));
        set(Lang::English);
        assert_eq!(both(), ("Yes", "3 of 5".to_string()));
    }

    #[test]
    fn understands_locales() {
        for locale in ["ru", "ru-RU", "ru_RU.UTF-8", "RU"] {
            assert_eq!(of_locale(locale), Lang::Russian, "{locale}");
        }
        for locale in ["en-US", "uz-UZ", "rup", "C", ""] {
            assert_eq!(of_locale(locale), Lang::English, "{locale}");
        }
    }
}
