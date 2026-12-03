//! Saved lists: a library list as it was filtered, kept under a name among the sidebar's
//! pins. The pin holds the name and the list, so both go where the pins go; the picture
//! chosen for it is a file in Rufin's data folder on this device, written when it is saved.

use std::path::PathBuf;

use library::{Collection, MemberRead, SidebarPin};
use localization::{msgid, tr, trn_with};

use crate::filters::{FilterChip, ListFilters};
use crate::route::{CollectionCategory, Route};
use crate::source::SourceOwner;
use crate::view::OpenOptions;

/// The list a saved pin opens, in whichever library is selected.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct SavedList {
    pub route: Route,
    pub category: CollectionCategory,
    pub filters: ListFilters,
}

/// What a saved pin shows.
#[derive(Clone, Debug, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct SavedView {
    pub id: String,
    pub name: String,
    pub list: SavedList,
    pub chips: Vec<FilterChip>,
    /// The list's name and how many filters it has on.
    pub summary: String,
    /// When its picture was written, in unix seconds; none without one.
    pub picture: Option<u64>,
}

impl SavedList {
    /// The list a page on `route` is saved as: a root list with a filter on.
    pub fn of(route: &Route, options: &OpenOptions) -> Option<Self> {
        let filters = options.filters.offered(route, options.category);
        (matches!(
            route,
            Route::Tracks | Route::Albums | Route::Artists | Route::AlbumArtists | Route::Favorites
        ) && !filters.is_empty())
        .then(|| Self {
            route: route.clone(),
            category: options.category,
            filters,
        })
    }

    /// The list a pin keeps.
    pub fn of_pin(pin: &SidebarPin) -> Option<Self> {
        match pin {
            SidebarPin::View { page, .. } => serde_json::from_str(page).ok(),
            _ => None,
        }
    }

    /// What its page opens with.
    pub fn options(&self) -> OpenOptions {
        OpenOptions {
            category: self.category,
            filters: self.filters.clone(),
            ..OpenOptions::default()
        }
    }

    /// The pin that keeps the list as `name`: the one with `id` again, or a new one.
    pub fn pin(&self, id: Option<String>, name: String) -> SidebarPin {
        SidebarPin::View {
            id: id.unwrap_or_else(|| format!("{:016x}", crate::playback::random_u64())),
            name,
            page: serde_json::to_string(self).unwrap_or_default(),
        }
    }

    fn lists_tracks(&self) -> bool {
        self.route == Route::Tracks
            || self.route == Route::Favorites && self.category == CollectionCategory::Tracks
    }

    /// The name of the list, untranslated.
    pub fn title(&self) -> &'static str {
        match (&self.route, self.category) {
            (Route::Albums, _) => msgid("Albums"),
            (Route::Artists, _) => msgid("Artists"),
            (Route::AlbumArtists, _) => msgid("Album Artists"),
            (Route::Favorites, _) => msgid("Favorites"),
            _ => msgid("Tracks"),
        }
    }

    /// The tracks a picture for the list is made from: the ones it lists, or for albums and
    /// artists the library's tracks in its genres and years.
    pub(crate) fn cover_read(
        &self,
        source: library::SourceKey,
        folder: Option<library::FolderKey>,
    ) -> MemberRead {
        let kept = self.filters.read(&self.route, self.category);
        let mut read = MemberRead::new(Collection::Source(source));
        read.folder = folder;
        read.filters = if self.lists_tracks() {
            kept
        } else {
            library::Filters {
                genres: kept.genres,
                year_from: kept.year_from,
                year_to: kept.year_to,
                ..library::Filters::default()
            }
        }
        .into();
        read
    }
}

impl SourceOwner {
    /// Where a saved list's picture is kept. An id is the hex a pin was made with; one that
    /// came from elsewhere names no file.
    fn saved_picture_file(&self, id: &str) -> Option<PathBuf> {
        (!id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| self.shared.saved_dir.join(id))
    }

    /// What a saved pin shows; none for a pin of another kind, or one whose list cannot be read.
    pub fn saved_view(&self, pin: &SidebarPin) -> Option<SavedView> {
        let SidebarPin::View { id, name, .. } = pin else {
            return None;
        };
        let list = SavedList::of_pin(pin)?;
        let chips = list.filters.chips();
        let picture = self
            .saved_picture_file(id)
            .and_then(|file| std::fs::metadata(file).ok())
            .and_then(|file| file.modified().ok())
            .and_then(|written| written.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|written| written.as_secs());
        Some(SavedView {
            id: id.clone(),
            name: name.clone(),
            summary: format!(
                "{} · {}",
                tr(list.title()),
                trn_with(
                    "{count} filter",
                    "{count} filters",
                    chips.len() as u64,
                    &[("count", &chips.len().to_string())],
                )
            ),
            list,
            chips,
            picture,
        })
    }

    /// The picture kept for a saved list.
    pub fn saved_picture(&self, id: &str) -> Option<Vec<u8>> {
        std::fs::read(self.saved_picture_file(id)?).ok()
    }

    /// Drops the picture kept for a pin that is no longer among the pins; other pins keep none.
    pub fn forget_saved(&self, pin: &SidebarPin) {
        if let SidebarPin::View { id, .. } = pin
            && let Some(file) = self.saved_picture_file(id)
        {
            let _ = std::fs::remove_file(file);
        }
    }

    /// Keeps `change` as a saved list's picture: a square of it, or none.
    pub fn set_saved_picture(
        &self,
        id: &str,
        change: &sources::ArtworkChange,
    ) -> Result<(), String> {
        let file = self
            .saved_picture_file(id)
            .ok_or_else(|| "Invalid saved list".to_owned())?;
        match change {
            sources::ArtworkChange::Replace(image) => {
                let picture = artwork::square_thumbnail_png(&image.bytes, 512)
                    .map_err(|error| error.to_string())?;
                std::fs::create_dir_all(&self.shared.saved_dir)
                    .and_then(|()| std::fs::write(file, picture))
                    .map_err(|error| error.to_string())
            }
            sources::ArtworkChange::Remove => match std::fs::remove_file(file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(error.to_string())
                }
                _ => Ok(()),
            },
        }
    }
}
