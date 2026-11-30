//! Lightweight bilingual (Simplified Chinese / English) UI localization.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Zh,
    En,
}

impl Lang {
    pub fn as_str(self) -> &'static str {
        match self {
            Lang::Zh => "zh",
            Lang::En => "en",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_lowercase().as_str() {
            "en" | "en-us" | "english" => Lang::En,
            _ => Lang::Zh,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Lang::Zh => "简体中文",
            Lang::En => "English",
        }
    }
}

static IS_EN: AtomicBool = AtomicBool::new(false);

pub fn set(lang: Lang) {
    IS_EN.store(lang == Lang::En, Ordering::Relaxed);
}

pub fn is_en() -> bool {
    IS_EN.load(Ordering::Relaxed)
}

#[inline]
pub fn t<'a>(zh: &'a str, en: &'a str) -> &'a str {
    if is_en() {
        en
    } else {
        zh
    }
}
