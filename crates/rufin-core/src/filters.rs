//! The filters a list page offers, what a read keeps for them, and what each shows of itself.

use crate::route::{CollectionCategory, Route};
use library::Fidelity;
use localization::{msgid, tr, tr_with, trn_with};

/// What a page keeps of its list, as its filter controls set it. A page reads the ones it
/// offers ([`filter_support`]) and leaves the rest alone.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct ListFilters {
    pub favorites: bool,
    pub downloaded: bool,
    pub videos: bool,
    /// Genre names: a row in any of them stays.
    pub genres: Vec<String>,
    pub year_from: Option<i16>,
    pub year_to: Option<i16>,
    pub rating: Option<RatingFilter>,
    /// Added within this many days.
    pub added_days: Option<u32>,
    pub fidelity: Option<library::Fidelity>,
}

/// The filters a page offers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct FilterSupport {
    pub favorites: bool,
    pub downloaded: bool,
    pub videos: bool,
    pub genres: bool,
    pub years: bool,
    pub rating: bool,
    pub added: bool,
    pub fidelity: bool,
}

impl FilterSupport {
    pub fn any(self) -> bool {
        self != Self::default()
    }
}

impl ListFilters {
    /// The filters a page on `route` has on: the ones it offers that are set.
    pub fn offered(&self, route: &Route, category: CollectionCategory) -> Self {
        let support = filter_support(route, category);
        Self {
            favorites: self.favorites && support.favorites,
            downloaded: self.downloaded && support.downloaded,
            videos: self.videos && support.videos,
            genres: if support.genres {
                self.genres.clone()
            } else {
                Vec::new()
            },
            year_from: self.year_from.filter(|_| support.years),
            year_to: self.year_to.filter(|_| support.years),
            rating: self.rating.filter(|_| support.rating),
            added_days: self.added_days.filter(|_| support.added),
            fidelity: self.fidelity.filter(|_| support.fidelity),
        }
    }

    /// What a read on `route` keeps; with `here`, only what plays on this device. Days count
    /// back from the start of today, so a day's reads share an order.
    pub(crate) fn read(
        &self,
        route: &Route,
        category: CollectionCategory,
        here: bool,
    ) -> library::Filters {
        let offered = self.offered(route, category);
        let today = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() / 86_400 * 86_400);
        library::Filters {
            home: route.home_block(),
            favorites: offered.favorites
                || matches!(
                    route,
                    Route::Favorites
                        | Route::ArtistFavoriteTracks(_)
                        | Route::AlbumArtistFavoriteTracks(_)
                ),
            downloaded: offered.downloaded,
            here,
            videos: offered.videos,
            no_album: matches!(
                route,
                Route::ArtistOtherTracks(_) | Route::AlbumArtistOtherTracks(_)
            ),
            genres: offered
                .genres
                .iter()
                .map(|genre| genre.to_lowercase())
                .collect(),
            year_from: offered.year_from,
            year_to: offered.year_to,
            rating: offered.rating.map(RatingFilter::range),
            added_since: offered.added_days.map(|days| {
                u32::try_from(today.saturating_sub(u64::from(days) * 86_400)).unwrap_or(u32::MAX)
            }),
            fidelity: offered.fidelity,
        }
    }
}

/// The filters a page on `route` offers. A track list keeps by its tracks' facts, an album
/// list by its albums' and an artist list by its artists'; an album's own page only narrows
/// to favorites and downloads, and a page that lists favorites has no switch for them.
pub fn filter_support(route: &Route, category: CollectionCategory) -> FilterSupport {
    let tracks = FilterSupport {
        favorites: true,
        downloaded: true,
        videos: true,
        genres: true,
        years: true,
        rating: true,
        added: true,
        fidelity: true,
    };
    let albums = FilterSupport {
        favorites: true,
        genres: true,
        years: true,
        rating: true,
        added: true,
        ..FilterSupport::default()
    };
    let artists = FilterSupport {
        favorites: true,
        rating: true,
        ..FilterSupport::default()
    };
    let of_category = match category {
        CollectionCategory::Tracks => tracks,
        CollectionCategory::Albums => albums,
        CollectionCategory::Artists => artists,
    };
    match route {
        Route::Tracks
        | Route::RecentlyPlayed
        | Route::MostPlayed
        | Route::ArtistTracks(_)
        | Route::AlbumArtistTracks(_)
        | Route::ArtistOtherTracks(_)
        | Route::AlbumArtistOtherTracks(_) => tracks,
        Route::ArtistFavoriteTracks(_) | Route::AlbumArtistFavoriteTracks(_) => FilterSupport {
            favorites: false,
            ..tracks
        },
        Route::Favorites => FilterSupport {
            favorites: false,
            ..of_category
        },
        Route::GenreDetail(_) if category == CollectionCategory::Tracks => FilterSupport {
            genres: false,
            ..tracks
        },
        Route::MoodDetail(_) if category == CollectionCategory::Tracks => tracks,
        Route::AlbumDetail(_) => FilterSupport {
            favorites: true,
            downloaded: true,
            ..FilterSupport::default()
        },
        Route::Albums | Route::NewlyAdded | Route::RecentlyReleased => albums,
        Route::Artists | Route::AlbumArtists => artists,
        _ => FilterSupport::default(),
    }
}

/// One of the filters a page can offer.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, serde::Deserialize, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum ListFilter {
    Favorites,
    Downloaded,
    Videos,
    Genre,
    Year,
    Rating,
    Added,
    Fidelity,
}

/// The days the Added filter offers.
pub const ADDED_DAYS: [u32; 4] = [7, 30, 90, 365];

/// A filter that is on, as its chip names it.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct FilterChip {
    pub kind: ListFilter,
    pub label: String,
}

impl ListFilter {
    pub const ALL: [Self; 8] = [
        Self::Favorites,
        Self::Downloaded,
        Self::Videos,
        Self::Genre,
        Self::Year,
        Self::Rating,
        Self::Added,
        Self::Fidelity,
    ];

    /// The filter's name, untranslated.
    pub fn title(self) -> &'static str {
        match self {
            Self::Favorites => msgid("Favorites"),
            Self::Downloaded => msgid("Downloaded"),
            Self::Videos => msgid("Videos"),
            Self::Genre => msgid("Genre"),
            Self::Year => msgid("Year"),
            Self::Rating => msgid("Rating"),
            Self::Added => msgid("Added"),
            Self::Fidelity => msgid("Quality"),
        }
    }
}

impl FilterSupport {
    pub fn offers(self, kind: ListFilter) -> bool {
        match kind {
            ListFilter::Favorites => self.favorites,
            ListFilter::Downloaded => self.downloaded,
            ListFilter::Videos => self.videos,
            ListFilter::Genre => self.genres,
            ListFilter::Year => self.years,
            ListFilter::Rating => self.rating,
            ListFilter::Added => self.added,
            ListFilter::Fidelity => self.fidelity,
        }
    }
}

/// What the Added filter shows for a number of days.
pub fn added_title(days: Option<u32>) -> String {
    match days {
        None => tr("Any time"),
        Some(90) => tr("Last 3 months"),
        Some(365) => tr("Last year"),
        Some(days) => trn_with(
            "Last {count} day",
            "Last {count} days",
            u64::from(days),
            &[("count", &days.to_string())],
        ),
    }
}

/// The ratings a list keeps, in half stars, compared as a smart playlist's Rating rule
/// compares them: above or below a rating, or from one to another. A row that is not rated
/// passes none of them.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum RatingFilter {
    Above { halves: u8 },
    Below { halves: u8 },
    Between { low: u8, high: u8 },
}

impl RatingFilter {
    /// The fewest and the most half stars that pass.
    fn range(self) -> (u8, u8) {
        match self {
            Self::Above { halves } => (halves.saturating_add(1), u8::MAX),
            // Below none, nothing passes.
            Self::Below { halves: 0 } => (1, 0),
            Self::Below { halves } => (0, halves - 1),
            Self::Between { low, high } => (low.min(high), low.max(high)),
        }
    }

    /// Which of [`rating_operator_titles`] it is.
    pub fn operator(self) -> usize {
        match self {
            Self::Above { .. } => 1,
            Self::Below { .. } => 2,
            Self::Between { .. } => 3,
        }
    }

    /// Its rating, and the second one a range has.
    pub fn halves(self) -> (u8, Option<u8>) {
        match self {
            Self::Above { halves } | Self::Below { halves } => (halves, None),
            Self::Between { low, high } => (low, Some(high)),
        }
    }

    /// The filter compared the way `operator` of [`rating_operator_titles`] does, with the
    /// rating `current` has: a range starts from it and ends at five stars. With no rating
    /// yet it keeps every rated row: above none, or below five stars.
    pub fn compared(current: Option<Self>, operator: usize) -> Option<Self> {
        let first = if operator == 2 { 10 } else { 0 };
        let (halves, high) = current.map_or((first, None), Self::halves);
        match operator {
            1 => Some(Self::Above { halves }),
            2 => Some(Self::Below { halves }),
            3 => Some(Self::Between {
                low: halves,
                high: high.unwrap_or(10),
            }),
            _ => None,
        }
    }

    /// The filter with its rating, or the second one of a range, set.
    pub fn rated(self, halves: u8, second: bool) -> Self {
        match self {
            Self::Above { .. } => Self::Above { halves },
            Self::Below { .. } => Self::Below { halves },
            Self::Between { low, .. } if second => Self::Between { low, high: halves },
            Self::Between { high, .. } => Self::Between { low: halves, high },
        }
    }
}

/// The ways the Rating filter compares: any rating, then a smart playlist rule's above, below
/// and range.
pub fn rating_operator_titles() -> [String; 4] {
    use library::{SmartPlaylistRuleField as Field, SmartPlaylistRuleOperator as Operator};
    let title = |operator| {
        tr(crate::settings::presentation::smart_operator_title(
            Field::Rating,
            operator,
        ))
    };
    [
        tr("Any"),
        title(Operator::Above),
        title(Operator::Below),
        title(Operator::Between),
    ]
}

/// What the Rating filter says where it has no stars to draw.
fn rating_title(rating: Option<RatingFilter>) -> String {
    let stars = |halves: u8| {
        if halves % 2 == 0 {
            format!("{} ★", halves / 2)
        } else {
            format!("{}.5 ★", halves / 2)
        }
    };
    match rating {
        None => tr("Any"),
        Some(RatingFilter::Above { halves }) => {
            tr_with("above {rating}", &[("rating", &stars(halves))])
        }
        Some(RatingFilter::Below { halves }) => {
            tr_with("below {rating}", &[("rating", &stars(halves))])
        }
        Some(RatingFilter::Between { low, high }) => {
            format!("{} – {}", stars(low), stars(high))
        }
    }
}

/// What the Quality filter shows.
pub fn fidelity_title(fidelity: Option<Fidelity>) -> String {
    match fidelity {
        None => tr("Any"),
        Some(Fidelity::Lossless) => tr("Lossless"),
        Some(Fidelity::HiRes) => tr("Hi-res"),
    }
}

impl ListFilters {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the filter is on.
    pub fn has(&self, kind: ListFilter) -> bool {
        match kind {
            ListFilter::Favorites => self.favorites,
            ListFilter::Downloaded => self.downloaded,
            ListFilter::Videos => self.videos,
            ListFilter::Genre => !self.genres.is_empty(),
            ListFilter::Year => self.year_from.is_some() || self.year_to.is_some(),
            ListFilter::Rating => self.rating.is_some(),
            ListFilter::Added => self.added_days.is_some(),
            ListFilter::Fidelity => self.fidelity.is_some(),
        }
    }

    /// The filters with one turned off.
    pub fn without(&self, kind: ListFilter) -> Self {
        let mut filters = self.clone();
        match kind {
            ListFilter::Favorites => filters.favorites = false,
            ListFilter::Downloaded => filters.downloaded = false,
            ListFilter::Videos => filters.videos = false,
            ListFilter::Genre => filters.genres.clear(),
            ListFilter::Year => (filters.year_from, filters.year_to) = (None, None),
            ListFilter::Rating => filters.rating = None,
            ListFilter::Added => filters.added_days = None,
            ListFilter::Fidelity => filters.fidelity = None,
        }
        filters
    }

    /// What a filter shows as its value: what it keeps, or that it keeps anything.
    pub fn value(&self, kind: ListFilter) -> String {
        match kind {
            ListFilter::Favorites | ListFilter::Downloaded | ListFilter::Videos => String::new(),
            ListFilter::Genre if self.genres.is_empty() => tr("Any"),
            ListFilter::Genre => self.genres.join(", "),
            ListFilter::Year => match (self.year_from, self.year_to) {
                (None, None) => tr("Any"),
                (Some(from), Some(to)) if from == to => from.to_string(),
                (Some(from), Some(to)) => format!("{from} – {to}"),
                (Some(from), None) => tr_with("From {year}", &[("year", &from.to_string())]),
                (None, Some(to)) => tr_with("Until {year}", &[("year", &to.to_string())]),
            },
            ListFilter::Rating => rating_title(self.rating),
            ListFilter::Added => added_title(self.added_days),
            ListFilter::Fidelity => fidelity_title(self.fidelity),
        }
    }

    /// The name a list saved with these filters starts with: what each filter keeps, as its
    /// chip says it, joined. A value that reads on its own goes without its filter's name.
    pub fn name(&self) -> String {
        self.chips()
            .into_iter()
            .map(|chip| match chip.kind {
                ListFilter::Genre | ListFilter::Year | ListFilter::Added | ListFilter::Fidelity => {
                    self.value(chip.kind)
                }
                _ => chip.label,
            })
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// A chip for each filter that is on, in the order the filters are listed.
    pub fn chips(&self) -> Vec<FilterChip> {
        ListFilter::ALL
            .into_iter()
            .filter(|kind| self.has(*kind))
            .map(|kind| {
                let title = tr(kind.title());
                let label = match kind {
                    ListFilter::Favorites | ListFilter::Downloaded | ListFilter::Videos => title,
                    _ => tr_with(
                        "{filter}: {value}",
                        &[("filter", &title), ("value", &self.value(kind))],
                    ),
                };
                FilterChip { kind, label }
            })
            .collect()
    }
}
