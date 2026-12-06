//! Which language the GUI starts in: the user's saved choice, else the
//! operating system's UI language, else English.

use super::Lang;
use std::path::{Path, PathBuf};

impl Lang {
    /// Stable code stored in the settings file.
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Tr => "tr",
            Self::De => "de",
            Self::Es => "es",
            Self::Pt => "pt-BR",
            Self::Fr => "fr",
            Self::Ru => "ru",
        }
    }

    /// Reads a language tag such as `de`, `de-AT`, `pt_BR`, `ru_RU.UTF-8` or
    /// `fr_FR@euro`; only the language part counts. Every Portuguese variant
    /// maps to Brazilian Portuguese.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let primary = tag
            .trim()
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match primary.as_str() {
            "en" => Some(Self::En),
            "tr" => Some(Self::Tr),
            "de" => Some(Self::De),
            "es" => Some(Self::Es),
            "pt" => Some(Self::Pt),
            "fr" => Some(Self::Fr),
            "ru" => Some(Self::Ru),
            _ => None,
        }
    }

    /// Windows language identifier (`LANGID`); only the primary language counts.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn from_langid(langid: u16) -> Option<Self> {
        match langid & 0x3ff {
            0x09 => Some(Self::En),
            0x1f => Some(Self::Tr),
            0x07 => Some(Self::De),
            0x0a => Some(Self::Es),
            0x16 => Some(Self::Pt),
            0x0c => Some(Self::Fr),
            0x19 => Some(Self::Ru),
            _ => None,
        }
    }
}

/// The language of the operating system's user interface, if it is one we have.
pub fn system_language() -> Option<Lang> {
    #[cfg(windows)]
    {
        // SAFETY: takes no arguments and only reads the user's settings.
        let langid = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        Lang::from_langid(langid)
    }
    #[cfg(not(windows))]
    {
        language_from_env(|name| std::env::var(name).ok())
    }
}

/// POSIX rule: `LC_ALL`, then `LC_MESSAGES`, then `LANG`; the first one that
/// is set and not empty decides (`C` / `POSIX` mean no translation: English).
#[cfg_attr(windows, allow(dead_code))]
fn language_from_env(get: impl Fn(&str) -> Option<String>) -> Option<Lang> {
    let value = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(get)
        .find(|v| !v.trim().is_empty())?;
    if matches!(value.trim(), "C" | "POSIX") {
        return Some(Lang::En);
    }
    Lang::from_tag(&value)
}

/// `%LOCALAPPDATA%\OpenRecover\settings.txt` on Windows, `$XDG_CONFIG_HOME/openrecover/settings.txt`
/// (default `~/.config/openrecover/settings.txt`) elsewhere.
fn settings_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty())?;
        Some(PathBuf::from(base).join("OpenRecover").join("settings.txt"))
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".config"))
            })?;
        Some(base.join("openrecover").join("settings.txt"))
    }
}

const LANGUAGE_KEY: &str = "language";

/// The language in a settings file: `language=<tag>` on a line of its own.
fn parse_settings(text: &str) -> Option<Lang> {
    text.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (key.trim() == LANGUAGE_KEY)
            .then(|| Lang::from_tag(value))
            .flatten()
    })
}

/// `text` with the language line set to `lang`; other lines stay as they are.
fn with_language(text: &str, lang: Lang) -> String {
    let line = format!("{}={}", LANGUAGE_KEY, lang.code());
    let mut out = String::new();
    let mut replaced = false;
    for existing in text.lines() {
        let is_language = existing
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == LANGUAGE_KEY);
        if is_language {
            if !replaced {
                out.push_str(&line);
                out.push('\n');
                replaced = true;
            }
        } else {
            out.push_str(existing);
            out.push('\n');
        }
    }
    if !replaced {
        out.push_str(&line);
        out.push('\n');
    }
    out
}

fn load_from(path: &Path) -> Option<Lang> {
    parse_settings(&std::fs::read_to_string(path).ok()?)
}

fn save_to(path: &Path, lang: Lang) -> std::io::Result<()> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Written beside the file and renamed over it, so a crash never leaves half a file.
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, with_language(&existing, lang))?;
    std::fs::rename(&tmp, path)
}

/// The language the user picked earlier, if one was saved.
pub fn saved_language() -> Option<Lang> {
    load_from(&settings_path()?)
}

/// Remembers the user's choice for the next start. A failure (read-only
/// profile and the like) only means the choice is not kept.
pub fn save_language(lang: Lang) {
    if let Some(path) = settings_path() {
        let _ = save_to(&path, lang);
    }
}

/// Language for a fresh start: saved choice, else the OS language, else English.
pub fn initial_language() -> Lang {
    saved_language()
        .or_else(system_language)
        .unwrap_or(Lang::En)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }
    }

    #[test]
    fn tags_map_to_languages() {
        for (tag, lang) in [
            ("de", Lang::De),
            ("de-AT", Lang::De),
            ("de_DE.UTF-8", Lang::De),
            ("es-MX", Lang::Es),
            ("es_ES.utf8", Lang::Es),
            ("pt", Lang::Pt),
            ("pt-BR", Lang::Pt),
            ("pt_PT", Lang::Pt),
            ("fr_CA", Lang::Fr),
            ("fr_FR@euro", Lang::Fr),
            ("ru-RU", Lang::Ru),
            ("tr_TR.UTF-8", Lang::Tr),
            ("en_US.UTF-8", Lang::En),
            ("EN-gb", Lang::En),
        ] {
            assert_eq!(Lang::from_tag(tag), Some(lang), "{tag}");
        }
        for tag in ["", "it_IT", "zh-CN", "C", "x"] {
            assert_eq!(Lang::from_tag(tag), None, "{tag}");
        }
    }

    #[test]
    fn codes_round_trip() {
        for lang in Lang::ALL {
            assert_eq!(Lang::from_tag(lang.code()), Some(lang));
        }
    }

    #[test]
    fn windows_language_ids() {
        // Primary language in the low ten bits, sublanguage above it.
        for (id, lang) in [
            (0x0409, Lang::En),
            (0x0809, Lang::En),
            (0x041f, Lang::Tr),
            (0x0407, Lang::De),
            (0x0c07, Lang::De),
            (0x0c0a, Lang::Es),
            (0x080a, Lang::Es),
            (0x0416, Lang::Pt),
            (0x0816, Lang::Pt),
            (0x040c, Lang::Fr),
            (0x0419, Lang::Ru),
        ] {
            assert_eq!(Lang::from_langid(id), Some(lang), "{id:#x}");
        }
        assert_eq!(Lang::from_langid(0x0410), None); // Italian
    }

    #[test]
    fn posix_environment_order() {
        assert_eq!(language_from_env(env(&[])), None);
        assert_eq!(
            language_from_env(env(&[("LANG", "fr_FR.UTF-8")])),
            Some(Lang::Fr)
        );
        // LC_ALL beats LC_MESSAGES beats LANG; empty values are skipped.
        assert_eq!(
            language_from_env(env(&[
                ("LANG", "de_DE.UTF-8"),
                ("LC_MESSAGES", "ru_RU.UTF-8"),
                ("LC_ALL", "es_ES.UTF-8"),
            ])),
            Some(Lang::Es)
        );
        assert_eq!(
            language_from_env(env(&[
                ("LC_ALL", ""),
                ("LC_MESSAGES", "ru_RU"),
                ("LANG", "de")
            ])),
            Some(Lang::Ru)
        );
        assert_eq!(language_from_env(env(&[("LANG", "C")])), Some(Lang::En));
        assert_eq!(language_from_env(env(&[("LANG", "POSIX")])), Some(Lang::En));
        // A language we do not have: no match, the caller falls back to English.
        assert_eq!(language_from_env(env(&[("LANG", "it_IT.UTF-8")])), None);
    }

    #[test]
    fn settings_file_text() {
        assert_eq!(parse_settings(""), None);
        assert_eq!(parse_settings("language=ru\n"), Some(Lang::Ru));
        assert_eq!(
            parse_settings("a=b\r\nlanguage = pt-BR\r\n"),
            Some(Lang::Pt)
        );
        assert_eq!(parse_settings("language=klingon\n"), None);
        assert_eq!(parse_settings("lang=de\n"), None);

        assert_eq!(with_language("", Lang::De), "language=de\n");
        // Other settings stay, the language line is replaced in place.
        assert_eq!(
            with_language("a=1\nlanguage=tr\nb=2\n", Lang::Fr),
            "a=1\nlanguage=fr\nb=2\n"
        );
        assert_eq!(with_language("a=1\n", Lang::En), "a=1\nlanguage=en\n");
    }

    #[test]
    fn settings_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("openrecover-i18n-{}", std::process::id()));
        let path = dir.join("nested").join("settings.txt");
        assert_eq!(load_from(&path), None);
        for lang in Lang::ALL {
            save_to(&path, lang).unwrap();
            assert_eq!(load_from(&path), Some(lang));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
