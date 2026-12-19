use crate::DeliveryKind;

/// The kinds of source Rufin connects to, and what each one does. Saved settings, the Store
/// and Connect records keep the kind as its name.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum SourceKind {
    Local,
    Webdav,
    Smb,
    Jellyfin,
    Emby,
    Plex,
    /// An OpenSubsonic server with Navidrome's extensions.
    Navidrome,
    Subsonic,
    Peer,
    /// musid-dli: many music services searched at once, with no catalog of its own.
    Musid,
}

impl SourceKind {
    const NAMES: [(Self, &'static str); 10] = [
        (Self::Local, "local"),
        (Self::Webdav, "webdav"),
        (Self::Smb, "smb"),
        (Self::Jellyfin, "jellyfin"),
        (Self::Emby, "emby"),
        (Self::Plex, "plex"),
        (Self::Navidrome, "navidrome"),
        (Self::Subsonic, "subsonic"),
        (Self::Peer, "peer"),
        (Self::Musid, "musid"),
    ];

    pub fn parse(name: &str) -> Option<Self> {
        Self::NAMES
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(kind, _)| *kind)
    }

    pub fn name(self) -> &'static str {
        Self::NAMES
            .iter()
            .find(|(kind, _)| *kind == self)
            .map_or("", |(_, name)| name)
    }

    /// Rufin reads the files itself, so albums come from tags and plays from Rufin's listens.
    pub fn file_library(self) -> bool {
        matches!(self, Self::Local | Self::Webdav | Self::Smb)
    }

    /// The SQL condition that `column` holds the kind of a file library.
    pub(crate) fn file_library_sql(column: &str) -> String {
        let kinds = Self::NAMES
            .iter()
            .filter(|(kind, _)| kind.file_library())
            .map(|(_, name)| format!("'{name}'"))
            .collect::<Vec<_>>();
        format!("{column} IN({})", kinds.join(","))
    }

    pub fn subsonic(self) -> bool {
        matches!(self, Self::Navidrome | Self::Subsonic)
    }

    /// Whether the server keeps a queue for its user, which Rufin saves to and restores from.
    pub fn keeps_queue(self) -> bool {
        self.subsonic()
    }

    /// Whether the server counts a play from the report that its playback started, as
    /// Jellyfin, Emby and Plex do. An OpenSubsonic server counts the plays Rufin sends it.
    pub fn counts_started_plays(self) -> bool {
        matches!(self, Self::Jellyfin | Self::Emby | Self::Plex)
    }

    /// Whether the server picks a radio's tracks itself.
    pub fn recommends(self) -> bool {
        matches!(self, Self::Jellyfin | Self::Emby | Self::Plex) || self.subsonic()
    }

    /// Whether a playlist can belong to the source: its server stores it.
    pub fn owns_playlists(self) -> bool {
        matches!(self, Self::Jellyfin | Self::Emby | Self::Plex) || self.subsonic()
    }

    /// Whether its server keeps smart playlists whose rules Rufin edits.
    pub fn smart_playlists(self) -> bool {
        matches!(self, Self::Plex | Self::Navidrome)
    }

    pub fn playlist_public(self) -> bool {
        matches!(self, Self::Jellyfin | Self::Emby) || self.subsonic()
    }

    pub fn playlist_tracks_can_repeat(self) -> bool {
        !matches!(self, Self::Jellyfin | Self::Plex)
    }

    /// Whether the server takes favorites, and whether it takes ratings. Plex has no
    /// favorites and Emby no numeric ratings; Rufin holds those values itself.
    pub fn delivers(self, delivery: DeliveryKind) -> bool {
        match delivery {
            DeliveryKind::Favorite => {
                matches!(self, Self::Jellyfin | Self::Emby) || self.subsonic()
            }
            DeliveryKind::Rating => matches!(self, Self::Jellyfin | Self::Plex) || self.subsonic(),
        }
    }

    /// Rufin keeps its copy of an accepted rating (0-100) that the server holds differently:
    /// Plex ratings, and half stars on a server that stores whole stars.
    pub fn keeps_rating(self, value: i64) -> bool {
        self == Self::Plex || (self.subsonic() && value % 20 != 0)
    }

    /// The source keeps whole stars, so half stars follow the app's setting: a peer's Local
    /// takes this device's setting too.
    pub fn offers_half_star_setting(self) -> bool {
        matches!(self, Self::Local | Self::Peer) || self.subsonic()
    }

    /// Half stars are on without the app's setting.
    pub fn half_stars(self) -> bool {
        matches!(self, Self::Jellyfin | Self::Emby | Self::Plex)
    }
}
