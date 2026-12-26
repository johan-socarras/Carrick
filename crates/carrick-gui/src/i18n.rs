//! The languages of the window.
//!
//! The English text in the code is the key: `t("Start sending")` gives it in
//! the language chosen under Settings, from `locales/<code>.txt`, and the
//! English itself when the language is English or a text is missing. A test
//! checks that every language has every text the code asks for.
//!
//! A file is a list of pairs: the English on one line, its translation on
//! the next after `= `. `{0}`, `{1}`… stand for what is filled in, and may
//! move around. A text with a count (`tn`) gives its forms separated by
//! ` | `, as many as the language has: Russian three (one, few, many),
//! Chinese and Japanese one, the others two (one, other).
//!
//! Chinese and Japanese need a font the window does not bring: the one the
//! system has (`cjk_font`). Without it they are not offered.

use std::{
    collections::HashMap,
    fmt::Display,
    path::PathBuf,
    sync::{
        atomic::{AtomicU8, Ordering},
        OnceLock,
    },
};

use eframe::egui;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    En,
    Es,
    Pt,
    Fr,
    De,
    It,
    Ru,
    Zh,
    Ja,
}

impl Lang {
    pub const ALL: [Lang; 9] = [Lang::En, Lang::Es, Lang::Pt, Lang::Fr, Lang::De, Lang::It, Lang::Ru, Lang::Zh, Lang::Ja];

    /// The code it is saved with, and the name of its file.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Es => "es",
            Lang::Pt => "pt",
            Lang::Fr => "fr",
            Lang::De => "de",
            Lang::It => "it",
            Lang::Ru => "ru",
            Lang::Zh => "zh",
            Lang::Ja => "ja",
        }
    }

    pub fn from_code(code: &str) -> Option<Lang> {
        Lang::ALL.into_iter().find(|l| l.code() == code)
    }

    /// Its own name, as someone who reads it looks for it.
    pub fn name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Es => "Español",
            Lang::Pt => "Português",
            Lang::Fr => "Français",
            Lang::De => "Deutsch",
            Lang::It => "Italiano",
            Lang::Ru => "Русский",
            Lang::Zh => "简体中文",
            Lang::Ja => "日本語",
        }
    }

    /// Whether it needs the system's font for Chinese or Japanese.
    pub fn needs_cjk(self) -> bool {
        matches!(self, Lang::Zh | Lang::Ja)
    }

    /// Whether its words can be put in small letters for the Terminal style:
    /// German nouns keep their capital, and Chinese and Japanese have none.
    pub fn lowercase(self) -> bool {
        !matches!(self, Lang::De | Lang::Zh | Lang::Ja)
    }

    /// Whether it writes decimals with a comma: `9,00 MiB`.
    pub fn decimal_comma(self) -> bool {
        matches!(self, Lang::Es | Lang::Pt | Lang::Fr | Lang::De | Lang::It | Lang::Ru)
    }

    fn file(self) -> &'static str {
        match self {
            Lang::En => "",
            Lang::Es => include_str!("../locales/es.txt"),
            Lang::Pt => include_str!("../locales/pt.txt"),
            Lang::Fr => include_str!("../locales/fr.txt"),
            Lang::De => include_str!("../locales/de.txt"),
            Lang::It => include_str!("../locales/it.txt"),
            Lang::Ru => include_str!("../locales/ru.txt"),
            Lang::Zh => include_str!("../locales/zh.txt"),
            Lang::Ja => include_str!("../locales/ja.txt"),
        }
    }

    /// Which form of a text with a count `n` takes, from 0.
    fn form(self, n: u64) -> usize {
        match self {
            Lang::Zh | Lang::Ja => 0,
            Lang::Ru => {
                let (ten, hundred) = (n % 10, n % 100);
                if ten == 1 && hundred != 11 {
                    0
                } else if (2..=4).contains(&ten) && !(12..=14).contains(&hundred) {
                    1
                } else {
                    2
                }
            }
            _ => usize::from(n != 1),
        }
    }

    /// How many forms its texts with a count have.
    pub fn forms(self) -> usize {
        match self {
            Lang::Zh | Lang::Ja => 1,
            Lang::Ru => 3,
            _ => 2,
        }
    }
}

/// The language on screen, as an index of `Lang::ALL`.
static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Lang {
    Lang::ALL[CURRENT.load(Ordering::Relaxed) as usize]
}

fn set_current(lang: Lang) {
    let i = Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0);
    CURRENT.store(i as u8, Ordering::Relaxed);
}

/// The texts of one language, read once.
fn table(lang: Lang) -> &'static HashMap<&'static str, &'static str> {
    static TABLES: OnceLock<Vec<HashMap<&'static str, &'static str>>> = OnceLock::new();
    let tables = TABLES.get_or_init(|| Lang::ALL.iter().map(|l| parse(l.file())).collect());
    &tables[Lang::ALL.iter().position(|l| *l == lang).unwrap_or(0)]
}

/// The pairs of a language file.
pub fn parse(text: &'static str) -> HashMap<&'static str, &'static str> {
    let mut map = HashMap::new();
    let mut key: Option<&'static str> = None;
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("= ") {
            if let Some(k) = key.take() {
                map.insert(k, value);
            }
        } else if line.trim().is_empty() || line.starts_with('#') {
            key = None;
        } else {
            key = Some(line);
        }
    }
    map
}

/// Marks a text kept in a constant as one to translate, for the test that
/// looks for every text in the code; `t` translates it where it is shown.
pub const fn k(en: &'static str) -> &'static str {
    en
}

/// `en` in `lang`, or `en` itself.
pub fn t_in(lang: Lang, en: &'static str) -> &'static str {
    if lang == Lang::En {
        return en;
    }
    table(lang).get(en).copied().unwrap_or(en)
}

/// `en` in the language on screen.
pub fn t(en: &'static str) -> &'static str {
    t_in(current(), en)
}

/// A text that came from elsewhere (the core): translated when it is one
/// the files know, as it is otherwise.
pub fn t_any(en: &str) -> String {
    let lang = current();
    if lang == Lang::En {
        return en.to_string();
    }
    table(lang).get(en).map(|s| s.to_string()).unwrap_or_else(|| en.to_string())
}

fn fill(text: &str, args: &[&dyn Display]) -> String {
    let mut out = text.to_string();
    for (i, arg) in args.iter().enumerate() {
        out = out.replace(&format!("{{{i}}}"), &arg.to_string());
    }
    out
}

/// `en` in the language on screen, with `{0}`, `{1}`… filled in.
pub fn tf(en: &'static str, args: &[&dyn Display]) -> String {
    fill(t(en), args)
}

pub fn tf_in(lang: Lang, en: &'static str, args: &[&dyn Display]) -> String {
    fill(t_in(lang, en), args)
}

/// A text with a count: `one` when English says one, `other` otherwise,
/// with `{0}` the count and `{1}`… the rest. The files keep it under `other`.
pub fn tn(n: u64, one: &'static str, other: &'static str, args: &[&dyn Display]) -> String {
    tn_in(current(), n, one, other, args)
}

pub fn tn_in(lang: Lang, n: u64, one: &'static str, other: &'static str, args: &[&dyn Display]) -> String {
    let mut all: Vec<&dyn Display> = vec![&n];
    all.extend_from_slice(args);
    if lang == Lang::En {
        return fill(if n == 1 { one } else { other }, &all);
    }
    let Some(forms) = table(lang).get(other) else {
        return fill(if n == 1 { one } else { other }, &all);
    };
    let forms: Vec<&str> = forms.split(" | ").collect();
    let form = forms.get(lang.form(n)).or(forms.last()).copied().unwrap_or(other);
    fill(form, &all)
}

/// The language "As the system is" means: the system's when Carrick speaks
/// it, English otherwise. Chinese other than simplified gets English.
pub fn system_lang() -> Lang {
    let tag = system_tag().unwrap_or_default().to_lowercase().replace('_', "-");
    let primary = tag.split(['-', '.', '@']).next().unwrap_or("");
    match primary {
        "zh" => {
            let traditional = ["tw", "hk", "mo", "hant"].iter().any(|r| tag.split(['-', '.']).any(|p| p == *r));
            if traditional {
                Lang::En
            } else {
                Lang::Zh
            }
        }
        code => Lang::from_code(code).unwrap_or(Lang::En),
    }
}

/// The system's language, like `es-ES` or `pt_BR.UTF-8`.
#[cfg(windows)]
fn system_tag() -> Option<String> {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buffer = [0u16; 85];
    // SAFETY: the buffer is as long as the call is told.
    let len = unsafe { GetUserDefaultLocaleName(buffer.as_mut_ptr(), buffer.len() as i32) };
    (len > 1).then(|| String::from_utf16_lossy(&buffer[..len as usize - 1]))
}

#[cfg(not(windows))]
fn system_tag() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
}

/// The font of the system with the characters of Chinese or Japanese, and
/// which face of the file it is.
pub fn cjk_font(lang: Lang) -> Option<(PathBuf, u32)> {
    let places: &[(&str, u32)] = if cfg!(windows) {
        match lang {
            Lang::Zh => &[(r"C:\Windows\Fonts\msyh.ttc", 0), (r"C:\Windows\Fonts\simsun.ttc", 0)],
            Lang::Ja => &[(r"C:\Windows\Fonts\YuGothR.ttc", 0), (r"C:\Windows\Fonts\meiryo.ttc", 0), (r"C:\Windows\Fonts\msgothic.ttc", 0)],
            _ => &[],
        }
    } else {
        // The Noto CJK collection holds JP, KR, SC, TC and HK, in that order.
        match lang {
            Lang::Zh => &[
                ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
                ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 2),
                ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 2),
                ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
                ("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf", 0),
            ],
            Lang::Ja => &[
                ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
                ("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0),
                ("/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc", 0),
                ("/usr/share/fonts/opentype/ipafont-gothic/ipagp.ttf", 0),
                ("/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf", 0),
            ],
            _ => &[],
        }
    };
    places.iter().map(|(p, i)| (PathBuf::from(p), *i)).find(|(p, _)| p.is_file())
}

/// The languages this computer can show: Chinese and Japanese only with
/// their font.
pub fn offered() -> Vec<Lang> {
    static OFFERED: OnceLock<Vec<Lang>> = OnceLock::new();
    OFFERED
        .get_or_init(|| Lang::ALL.into_iter().filter(|l| !l.needs_cjk() || cjk_font(*l).is_some()).collect())
        .clone()
}

/// Asks for the font of Chinese and Japanese while Settings, General is on
/// screen, so their own names (简体中文, 日本語) are not empty boxes in another
/// language. It comes with the next frame.
pub fn want_cjk_names(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("carrick-cjk-names"), true));
}

/// Whether the window has a font for Chinese and Japanese right now.
pub fn cjk_ready(ctx: &egui::Context) -> bool {
    let loaded: Option<(Lang, Vec<(PathBuf, u32)>)> = ctx.data(|d| d.get_temp(egui::Id::unique("carrick-language-fonts")));
    let has = |l: Lang| cjk_font(l).is_none_or(|f| loaded.as_ref().is_some_and(|(_, fonts)| fonts.contains(&f)));
    has(Lang::Zh) && has(Lang::Ja)
}

/// Puts `lang` on screen (None: as the system is; English when `system` is
/// off, as in the tests), with the font it needs. Cheap when nothing changed.
pub fn apply(ctx: &egui::Context, chosen: Option<Lang>, system: bool) {
    let mut lang = chosen.unwrap_or_else(|| if system { system_lang() } else { Lang::En });
    if lang.needs_cjk() && cjk_font(lang).is_none() {
        lang = Lang::En;
    }
    set_current(lang);
    // The font for the language; and, once Settings showed the list of
    // languages, the fonts that write the names of Chinese and Japanese too,
    // each in its own: Yu Gothic has no simplified Chinese. Once loaded they stay.
    let names = ctx.data(|d| d.get_temp::<bool>(egui::Id::unique("carrick-cjk-names"))).unwrap_or(false);
    let mut wanted_fonts: Vec<(PathBuf, u32)> = Vec::new();
    let mut add = |l: Lang| {
        if let Some(font) = cjk_font(l) {
            if !wanted_fonts.contains(&font) {
                wanted_fonts.push(font);
            }
        }
    };
    if lang.needs_cjk() {
        add(lang);
    }
    if names {
        add(Lang::Zh);
        add(Lang::Ja);
    }
    let id = egui::Id::unique("carrick-language-fonts");
    let wanted = (lang, wanted_fonts.clone());
    let loaded: Option<(Lang, Vec<(PathBuf, u32)>)> = ctx.data(|d| d.get_temp(id));
    if loaded.as_ref() == Some(&wanted) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(id, wanted));
    let mut fonts = egui::FontDefinitions::default();
    for (n, (path, index)) in wanted_fonts.into_iter().enumerate() {
        if let Ok(bytes) = std::fs::read(&path) {
            let mut data = egui::FontData::from_owned(bytes);
            data.index = index;
            // Yu Gothic, the Japanese font of Windows, sits high beside the
            // window's own letters: lowered to their line.
            if path.to_string_lossy().contains("YuGoth") {
                data.tweak = egui::FontTweak { y_offset_factor: 0.14, ..Default::default() };
            }
            let name = format!("cjk-{n}");
            fonts.font_data.insert(name.clone(), std::sync::Arc::new(data));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push(name.clone());
            }
        }
    }
    // The file browser's own letters, those of the system's explorer, with
    // the window's behind them for what they lack.
    let mut explorer = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    if let Some(bytes) = crate::explorer::system_font().and_then(|p| std::fs::read(p).ok()) {
        fonts.font_data.insert(crate::explorer::FONT.into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        explorer.insert(0, crate::explorer::FONT.into());
    }
    fonts.families.insert(egui::FontFamily::Name(crate::explorer::FONT.into()), explorer);
    ctx.set_fonts(fonts);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every text the code translates, read from the code itself: the first
    /// literal of `t(…)` and `tf(…)`, the second of `tn(…)`.
    fn keys_in_code() -> Vec<String> {
        let mut keys = Vec::new();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "rs") || path.file_name().is_some_and(|n| n == "i18n.rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (call, literal) in [("t(", 1), ("tf(", 1), ("k(", 1), ("tn(", 2)] {
                let mut rest = text.as_str();
                while let Some(at) = rest.find(call) {
                    let before = rest[..at].chars().last();
                    rest = &rest[at + call.len()..];
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                        continue;
                    }
                    // Only a text written out: `t(OPEN_FOLDER)` is found at its `k("…")`.
                    if literal == 1 && !rest.trim_start().starts_with('"') {
                        continue;
                    }
                    let mut tail = rest;
                    let mut found = None;
                    for _ in 0..literal {
                        let Some(open) = tail.find('"') else { break };
                        let body = &tail[open + 1..];
                        let mut end = 0;
                        let bytes = body.as_bytes();
                        while end < bytes.len() && !(bytes[end] == b'"' && (end == 0 || bytes[end - 1] != b'\\')) {
                            end += 1;
                        }
                        found = Some(body[..end].replace("\\\"", "\""));
                        tail = &body[(end + 1).min(body.len())..];
                    }
                    if let Some(key) = found {
                        keys.push(key);
                    }
                }
            }
        }
        keys.sort();
        keys.dedup();
        keys
    }

    fn placeholders(text: &str) -> Vec<String> {
        let mut found: Vec<String> = (0..6).map(|i| format!("{{{i}}}")).filter(|p| text.contains(p.as_str())).collect();
        found.sort();
        found
    }

    #[test]
    fn every_language_has_every_text() {
        let keys = keys_in_code();
        assert!(keys.len() > 100, "only {} texts found in the code", keys.len());
        let mut problems = Vec::new();
        for lang in Lang::ALL.into_iter().filter(|l| *l != Lang::En) {
            let table = parse(lang.file());
            for key in &keys {
                match table.get(key.as_str()) {
                    None => problems.push(format!("{}: missing {key:?}", lang.code())),
                    Some(value) => {
                        for form in value.split(" | ") {
                            // A form may leave the count out ("一个文件"), never add one.
                            let wanted = placeholders(key);
                            let has = placeholders(form);
                            if has.iter().any(|p| !wanted.contains(p) && p != "{0}") {
                                problems.push(format!("{}: {key:?} has a placeholder the English does not", lang.code()));
                            }
                        }
                    }
                }
            }
            for key in table.keys() {
                if !keys.iter().any(|k| k == key) {
                    problems.push(format!("{}: {key:?} is no longer in the code", lang.code()));
                }
            }
        }
        assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
    }

    #[test]
    fn counts_take_the_right_form() {
        assert_eq!(Lang::Ru.form(1), 0);
        assert_eq!(Lang::Ru.form(3), 1);
        assert_eq!(Lang::Ru.form(5), 2);
        assert_eq!(Lang::Ru.form(11), 2);
        assert_eq!(Lang::Ru.form(21), 0);
        assert_eq!(Lang::Ru.form(22), 1);
        assert_eq!(Lang::Es.form(0), 1);
        // The forms for one say "1": 0 takes the other, in every language.
        assert_eq!(Lang::Fr.form(0), 1);
        assert_eq!(tn_in(Lang::En, 1, "1 file", "{0} files", &[]), "1 file");
        assert_eq!(tn_in(Lang::En, 3, "1 file", "{0} files", &[]), "3 files");
    }

    #[test]
    fn english_is_the_text_itself() {
        assert_eq!(t_in(Lang::En, "Start sending"), "Start sending");
        assert_eq!(tf_in(Lang::En, "Version {0}", &[&"0.4.2"]), "Version 0.4.2");
    }
}
