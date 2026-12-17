//! A language for one piece of work, apart from the process's: what the browser controller
//! answers a request in. A browser gets Rufin's chosen language, or, while Rufin follows the
//! system, the first of its own languages Rufin has a catalog for. The language rides with the
//! request's work (`in_language` for its futures and streams, `carried` for its blocking jobs),
//! and `tr` reads it before the process's catalogs.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use parking_lot::Mutex;
use std::task::{Context, Poll};

/// One language's catalog, as loaded for requests, with the catalog's name.
#[derive(Clone)]
pub struct Language(Arc<(String, spiritless_po::Catalog)>);

thread_local! {
    // Already const; Clippy asks again on Android's target, as in library's catalog views.
    #[allow(clippy::missing_const_for_thread_local)]
    static CURRENT: RefCell<Option<Language>> = const { RefCell::new(None) };
}

/// The language `id` names (a catalog's name, such as `pt_BR`), when Rufin has its catalog.
/// English has none: it is the messages themselves.
pub fn language(id: &str) -> Option<Language> {
    static LOADED: LazyLock<Mutex<HashMap<String, Option<Language>>>> =
        LazyLock::new(Mutex::default);
    let mut loaded = LOADED.lock();
    loaded
        .entry(id.to_string())
        .or_insert_with(|| {
            let mut catalog = spiritless_po::Catalog::new();
            catalog
                .add_str(&super::platform::request_catalog(id)?)
                .ok()?;
            Some(Language(Arc::new((id.to_string(), catalog))))
        })
        .clone()
}

/// The first language of an `Accept-Language` header Rufin has a catalog for, in the order
/// the browser prefers them; English, or nothing Rufin has, leaves the messages as they are.
pub fn accepted_language(header: &str) -> Option<Language> {
    let mut tags = header
        .split(',')
        .filter_map(|part| {
            let mut fields = part.trim().split(';');
            let tag = fields.next()?.trim();
            let quality = fields
                .find_map(|field| field.trim().strip_prefix("q="))
                .and_then(|value| value.parse::<f32>().ok())
                .unwrap_or(1.0);
            (!tag.is_empty() && tag != "*" && quality > 0.0).then_some((tag, quality))
        })
        .collect::<Vec<_>>();
    // Stable: equal weights keep the browser's order.
    tags.sort_by(|left, right| right.1.total_cmp(&left.1));
    for (tag, _) in tags {
        let mut parts = tag.split('-');
        let base = parts.next().unwrap_or_default().to_ascii_lowercase();
        if base == "en" {
            return None;
        }
        let rest = parts.collect::<Vec<_>>();
        // Chinese catalogs are named by script; a region names the script it writes.
        let script = match (
            base.as_str(),
            rest.first().map(|part| part.to_ascii_uppercase()),
        ) {
            ("zh", Some(part)) if matches!(part.as_str(), "HANT" | "TW" | "HK" | "MO") => {
                Some("Hant")
            }
            ("zh", _) => Some("Hans"),
            _ => None,
        };
        let candidates = script
            .map(|script| vec![format!("{base}_{script}")])
            .unwrap_or_else(|| {
                let mut candidates = rest
                    .first()
                    .map(|region| vec![format!("{base}_{}", region.to_ascii_uppercase())])
                    .unwrap_or_default();
                candidates.push(base.clone());
                candidates
            });
        if let Some(language) = candidates.iter().find_map(|id| language(id)) {
            return Some(language);
        }
    }
    None
}

/// The language the work on this thread is in now, if it isn't the process's.
pub fn current_language() -> Option<Language> {
    CURRENT.with(|current| current.borrow().clone())
}

/// Runs `work` in `language`.
pub fn with_language<R>(language: Option<Language>, work: impl FnOnce() -> R) -> R {
    let previous = CURRENT.with(|current| current.replace(language));
    let result = work();
    CURRENT.with(|current| current.replace(previous));
    result
}

/// `work`, to run elsewhere (a blocking job) in the language it is made in.
pub fn carried<R>(work: impl FnOnce() -> R) -> impl FnOnce() -> R {
    let language = current_language();
    move || with_language(language, work)
}

/// `future`, run in `language` each time it is polled, wherever that is.
pub fn in_language<F: Future>(language: Option<Language>, future: F) -> InLanguage<F> {
    InLanguage {
        language,
        inner: Box::pin(future),
    }
}

pub struct InLanguage<F> {
    language: Option<Language>,
    inner: Pin<Box<F>>,
}

impl<F: Future> Future for InLanguage<F> {
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Self::Output> {
        let language = self.language.clone();
        with_language(language, || self.inner.as_mut().poll(context))
    }
}

impl Language {
    pub(crate) fn gettext(&self, message: &str) -> Option<String> {
        let catalog = &self.0.1;
        catalog
            .index()
            .contains_key(message)
            .then(|| catalog.gettext(message).to_owned())
    }

    pub(crate) fn ngettext(&self, singular: &str, plural: &str, count: u64) -> Option<String> {
        let catalog = &self.0.1;
        let count = count.min(u64::from(u32::MAX)) as spiritless_po::PluralUInt;
        catalog
            .index()
            .contains_key(singular)
            .then(|| catalog.ngettext(singular, plural, count).to_owned())
    }

    /// Its BCP 47 tag, as a page declares its language: `pt_BR` is `pt-BR`.
    pub fn tag(&self) -> String {
        self.0.0.replace('_', "-")
    }
}

/// The language the work at hand is in, as a page declares it.
pub fn current_tag() -> String {
    current_language().map_or_else(|| "en".to_string(), |language| language.tag())
}

/// A compiled catalog (`.mo`) as the catalog text it was compiled from, which the catalog
/// reader takes, plural rule and all. None when it is not one.
#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn mo_as_po(bytes: &[u8]) -> Option<String> {
    let word = |at: usize, little: bool| -> Option<usize> {
        let field: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(field)
        } else {
            u32::from_be_bytes(field)
        } as usize)
    };
    let little = match word(0, true)? {
        0x9504_12de => true,
        0xde12_0495 => false,
        _ => return None,
    };
    let (count, originals, translations) = (word(8, little)?, word(12, little)?, word(16, little)?);
    let text = |table: usize, index: usize| -> Option<&str> {
        let length = word(table + index * 8, little)?;
        let offset = word(table + index * 8 + 4, little)?;
        std::str::from_utf8(bytes.get(offset..offset + length)?).ok()
    };
    let quoted = |value: &str| {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('"');
        for character in value.chars() {
            match character {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\t' => out.push_str("\\t"),
                '\r' => out.push_str("\\r"),
                other => out.push(other),
            }
        }
        out.push('"');
        out
    };
    let mut po = String::new();
    for index in 0..count {
        let (original, translation) = (text(originals, index)?, text(translations, index)?);
        let (context, original) = match original.split_once('\u{4}') {
            Some((context, original)) => (Some(context), original),
            None => (None, original),
        };
        if let Some(context) = context {
            po.push_str(&format!("msgctxt {}\n", quoted(context)));
        }
        match original.split_once('\0') {
            Some((singular, plural)) => {
                po.push_str(&format!(
                    "msgid {}\nmsgid_plural {}\n",
                    quoted(singular),
                    quoted(plural)
                ));
                for (form, text) in translation.split('\0').enumerate() {
                    po.push_str(&format!("msgstr[{form}] {}\n", quoted(text)));
                }
            }
            None => po.push_str(&format!(
                "msgid {}\nmsgstr {}\n",
                quoted(original),
                quoted(translation)
            )),
        }
        po.push('\n');
    }
    Some(po)
}

#[cfg(all(test, not(target_os = "android")))]
mod tests {
    use super::*;

    fn cancel_in(header: &str) -> String {
        with_language(accepted_language(header), || crate::tr("Cancel"))
    }

    #[test]
    fn a_request_is_answered_in_the_first_of_the_browsers_languages_rufin_has() {
        assert_eq!(cancel_in("de-DE,de;q=0.9,en;q=0.8"), "Abbrechen");
        assert_eq!(cancel_in("pt-BR"), "Cancelar");
        assert_eq!(cancel_in("zh-TW,zh;q=0.8"), "取消");
        // Weights order the languages; English first keeps the messages as they are.
        assert_eq!(cancel_in("fr;q=0.1, de;q=0.9"), "Abbrechen");
        assert_eq!(cancel_in("en-US,de;q=0.5"), "Cancel");
        assert_eq!(cancel_in("xx-YY"), "Cancel");
        // Each language's own plural rule: Russian has three forms.
        let tracks =
            |count| with_language(accepted_language("ru"), || crate::track_count_text(count));
        assert_eq!(
            [tracks(1), tracks(3), tracks(5)],
            ["1 трек", "3 трека", "5 треков"]
        );
        // The language goes with the work it was given to, not past it.
        let carried = with_language(accepted_language("de"), || carried(|| crate::tr("Cancel")));
        assert_eq!(carried(), "Abbrechen");
        assert!(current_language().is_none());
    }
}
