//! Translations ("language files").
//!
//! The apps are written in English. Each repository keeps its translations as
//! gettext PO files (`po/<language>.po`, edited with any PO tool); they are
//! compiled into the binary, so there are no files to install and nothing can
//! get out of sync with the program. A PO file in
//! `~/.local/share/aco/locale/<language>/<domain>.po` or
//! `/usr/share/aco/locale/<language>/<domain>.po` adds a language or overrides
//! the built-in one without rebuilding.
//!
//! The language comes from the usual variables: `LANGUAGE` (a list such as
//! `de:en`), then `LC_ALL`, `LC_MESSAGES`, `LANG`. Untranslated text stays
//! English.
//!
//! ```ignore
//! aco_common::i18n::init("aco-files", &[("de", include_str!("../po/de.po"))]);
//! let title = aco_common::tr!("Properties");
//! let status = aco_common::tr!("{} folders, {} files", folders, files);
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::OnceLock;

/// Translations of one domain for the chosen language: msgid -> msgstr
/// (plural forms as several strings).
#[derive(Default)]
struct Catalog(HashMap<String, Vec<String>>);

static APP: OnceLock<Catalog> = OnceLock::new();
static COMMON: OnceLock<Catalog> = OnceLock::new();

/// Languages to try, most wanted first: "de_DE.UTF-8" gives "de_DE", "de".
pub fn languages() -> Vec<String> {
    let mut wanted = Vec::new();
    let mut push = |value: &str| {
        let base = value.split(['.', '@']).next().unwrap_or("");
        if base.is_empty() || base == "C" || base == "POSIX" {
            return;
        }
        for candidate in [base, base.split('_').next().unwrap_or(base)] {
            if !wanted.iter().any(|w: &String| w == candidate) {
                wanted.push(candidate.to_owned());
            }
        }
    };
    if let Ok(list) = std::env::var("LANGUAGE") {
        list.split(':').for_each(&mut push);
    }
    for name in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(name) {
            if !value.is_empty() {
                push(&value);
                break;
            }
        }
    }
    wanted
}

fn external(language: &str, domain: &str) -> Option<String> {
    let user = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    user.into_iter()
        .chain([PathBuf::from("/usr/share")])
        .map(|base| base.join("aco/locale").join(language).join(format!("{domain}.po")))
        .find_map(|path| std::fs::read_to_string(path).ok())
}

fn load(domain: &str, embedded: &[(&str, &str)]) -> Catalog {
    for language in languages() {
        if language == "en" {
            break;
        }
        if let Some(text) = external(&language, domain) {
            return parse(&text);
        }
        if let Some((_, text)) = embedded.iter().find(|(l, _)| *l == language) {
            return parse(text);
        }
    }
    Catalog::default()
}

/// Load the app's translations. Call once at startup, before building any UI.
pub fn init(domain: &str, embedded: &[(&str, &str)]) {
    let _ = APP.set(load(domain, embedded));
    common();
}

fn common() -> &'static Catalog {
    COMMON.get_or_init(|| load("aco-common", &[("de", include_str!("../po/de.po"))]))
}

fn lookup(text: &str, index: usize) -> Option<&'static str> {
    [APP.get(), Some(common())]
        .into_iter()
        .flatten()
        .find_map(|catalog| catalog.0.get(text))
        .and_then(|forms| forms.get(index).or_else(|| forms.first()))
        .map(String::as_str)
        .filter(|s| !s.is_empty())
}

/// The translation of `text`, or `text` itself.
pub fn tr(text: &str) -> String {
    lookup(text, 0).unwrap_or(text).to_owned()
}

/// Singular or plural form for `n` (rule n != 1, right for German and English).
pub fn ntr(singular: &str, plural: &str, n: u64) -> String {
    let index = usize::from(n != 1);
    match lookup(singular, index) {
        Some(found) => found.to_owned(),
        None if n == 1 => singular.to_owned(),
        None => plural.to_owned(),
    }
}

/// Replace the `{}` placeholders of a (translated) text in order.
pub fn fill(template: &str, values: &[&dyn std::fmt::Display]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(template.len());
    let mut values = values.iter();
    let mut rest = template;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        match values.next() {
            Some(value) => {
                let _ = write!(out, "{value}");
            }
            None => out.push_str("{}"),
        }
        rest = &rest[at + 2..];
    }
    out.push_str(rest);
    out
}

/// `tr!("Text")` translates; `tr!("{} of {}", a, b)` also fills the placeholders.
#[macro_export]
macro_rules! tr {
    ($text:literal) => {
        $crate::i18n::tr($text)
    };
    ($text:literal, $($value:expr),+ $(,)?) => {
        $crate::i18n::fill(&$crate::i18n::tr($text), &[$(&$value as &dyn ::std::fmt::Display),+])
    };
}

/// Minimal PO reader: msgid, msgid_plural, msgstr and msgstr[n] with
/// continuation lines and the usual escapes; fuzzy entries are skipped.
fn parse(text: &str) -> Catalog {
    #[derive(PartialEq)]
    enum Field {
        None,
        Id,
        Plural,
        Str(usize),
    }
    let mut catalog = HashMap::new();
    let (mut id, mut forms, mut field, mut fuzzy) = (String::new(), Vec::<String>::new(), Field::None, false);
    let mut flush = |id: &mut String, forms: &mut Vec<String>, fuzzy: &mut bool| {
        if !id.is_empty() && !*fuzzy && forms.iter().any(|f| !f.is_empty()) {
            catalog.insert(std::mem::take(id), std::mem::take(forms));
        }
        id.clear();
        forms.clear();
        *fuzzy = false;
    };
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            continue;
        }
        // Comments belong to the entry that follows: finish the current one first.
        if line.starts_with('#') {
            if matches!(field, Field::Str(_)) {
                flush(&mut id, &mut forms, &mut fuzzy);
                field = Field::None;
            }
            if line.starts_with("#,") && line.contains("fuzzy") {
                fuzzy = true;
            }
            continue;
        }
        let (start, rest) = if let Some(rest) = line.strip_prefix("msgid_plural ") {
            (Some(Field::Plural), rest)
        } else if let Some(rest) = line.strip_prefix("msgid ") {
            if matches!(field, Field::Str(_)) {
                flush(&mut id, &mut forms, &mut fuzzy);
            }
            (Some(Field::Id), rest)
        } else if let Some(rest) = line.strip_prefix("msgstr[") {
            let (index, rest) = rest.split_once("] ").unwrap_or(("0", rest));
            (Some(Field::Str(index.parse().unwrap_or(0))), rest)
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            (Some(Field::Str(0)), rest)
        } else {
            (None, line)
        };
        if let Some(new) = start {
            field = new;
        }
        let value = unquote(rest);
        match field {
            Field::Id => id.push_str(&value),
            Field::Str(index) => {
                if forms.len() <= index {
                    forms.resize(index + 1, String::new());
                }
                forms[index].push_str(&value);
            }
            Field::Plural | Field::None => {}
        }
    }
    flush(&mut id, &mut forms, &mut fuzzy);
    Catalog(catalog)
}

fn unquote(text: &str) -> String {
    let inner = text.trim().strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or("");
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_entries_plurals_and_escapes() {
        let catalog = parse(
            "msgid \"\"\nmsgstr \"Content-Type: text/plain; charset=UTF-8\\n\"\n\n\
             msgid \"Open\"\nmsgstr \"Öffnen\"\n\n\
             #, fuzzy\nmsgid \"Old\"\nmsgstr \"Alt\"\n\n\
             msgid \"{} file\"\nmsgid_plural \"{} files\"\nmsgstr[0] \"{} Datei\"\nmsgstr[1] \"{} Dateien\"\n\n\
             msgid \"\"\n\"Two \\\"lines\\\"\"\nmsgstr \"Zwei\\n\"\n\"Zeilen\"\n",
        );
        assert_eq!(catalog.0["Open"], vec!["Öffnen"]);
        assert!(!catalog.0.contains_key("Old"));
        assert_eq!(catalog.0["{} file"], vec!["{} Datei", "{} Dateien"]);
        assert_eq!(catalog.0["Two \"lines\""], vec!["Zwei\nZeilen"]);
        assert!(!catalog.0.contains_key(""));
    }

    #[test]
    fn fills_placeholders_in_order() {
        assert_eq!(fill("{} von {}", &[&1, &"3"]), "1 von 3");
        assert_eq!(fill("{} and {}", &[&"x"]), "x and {}");
    }
}
