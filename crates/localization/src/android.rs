use parking_lot::RwLock;
use std::collections::HashMap;

use spiritless_po::Catalog;

static CATALOGS: RwLock<Vec<Catalog>> = RwLock::new(Vec::new());

/// Installs UTF-8 PO catalogs in language preference order.
///
/// The Android host selects the catalogs from its language preferences and
/// packaged assets. An empty list selects English. Invalid catalogs leave the
/// current translations in place; successful installation also updates readers
/// while the playback service remains alive.
pub fn install_catalogs(catalogs: &[&str]) -> Result<HashMap<String, String>, String> {
    let catalogs = catalogs
        .iter()
        .enumerate()
        .map(|(index, contents)| {
            let mut catalog = Catalog::new();
            catalog
                .add_str(contents)
                .map_err(|error| format!("could not parse translation catalog {index}: {error}"))?;
            Ok(catalog)
        })
        .collect::<Result<Vec<_>, String>>()?;
    let messages = catalogs
        .iter()
        .rev()
        .flat_map(|catalog| {
            catalog.index().keys().map(|message| {
                (
                    message.clone(),
                    super::with_product_name(catalog.gettext(message).to_owned()),
                )
            })
        })
        .collect();
    *CATALOGS.write() = catalogs;
    Ok(messages)
}

pub(crate) fn tr(message: &str) -> String {
    let catalogs = CATALOGS.read();
    catalogs
        .iter()
        .find(|catalog| catalog.index().contains_key(message))
        .map_or(message, |catalog| catalog.gettext(message))
        .to_owned();
    super::with_product_name(text)
}

pub(crate) fn trn(singular: &str, plural: &str, count: u64) -> String {
    let count = count.min(u64::from(u32::MAX)) as usize;
    let catalogs = CATALOGS.read();
    catalogs
        .iter()
        .find(|catalog| catalog.index().contains_key(singular))
        .map_or_else(
            || if count == 1 { singular } else { plural },
            |catalog| catalog.ngettext(singular, plural, count),
        )
        .to_owned();
    super::with_product_name(text)
}

/// Where another language's catalog comes from: the app reads its packaged `<id>.po`.
type CatalogSource = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;
static SOURCE: RwLock<Option<CatalogSource>> = RwLock::new(None);

/// Lets requests load catalogs other than the device's own, from the app's packaged ones.
pub fn set_catalog_source(source: impl Fn(&str) -> Option<String> + Send + Sync + 'static) {
    *SOURCE.write() = Some(Box::new(source));
}

/// A language's catalog text, as the app packages it.
pub(crate) fn request_catalog(id: &str) -> Option<String> {
    SOURCE.read().as_ref()?(id)
}
