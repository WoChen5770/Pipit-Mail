use crate::config::UiLanguage;
use std::sync::atomic::{AtomicU8, Ordering};

static LANGUAGE: AtomicU8 = AtomicU8::new(UiLanguage::ZhCn as u8);

pub fn set_language(language: UiLanguage) {
    LANGUAGE.store(language as u8, Ordering::Relaxed);
}

pub fn current_language() -> UiLanguage {
    match LANGUAGE.load(Ordering::Relaxed) {
        value if value == UiLanguage::En as u8 => UiLanguage::En,
        _ => UiLanguage::ZhCn,
    }
}

pub fn pick<T>(zh_cn: T, en: T) -> T {
    pick_for(current_language(), zh_cn, en)
}

pub fn pick_for<T>(language: UiLanguage, zh_cn: T, en: T) -> T {
    match language {
        UiLanguage::ZhCn => zh_cn,
        UiLanguage::En => en,
    }
}

#[macro_export]
macro_rules! localized_format {
    ($zh_cn:literal, $en:literal $(, $($args:tt)*)?) => {
        match $crate::i18n::current_language() {
            $crate::config::UiLanguage::ZhCn => ::std::format!($zh_cn $(, $($args)*)?),
            $crate::config::UiLanguage::En => ::std::format!($en $(, $($args)*)?),
        }
    };
}

pub use crate::localized_format as format;
