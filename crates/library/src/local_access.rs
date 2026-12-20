//! Folder mapping: where a server's files are on this device. A source keeps folder pairs, each
//! a server folder and the folder that holds the same files here. The saved pairs are resolved
//! when a track is read, so they cover every track the server lists, including ones added later.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use crate::LocalMediaLocation;

/// One saved pair: the server's files under `server_folder` are under `local_folder` here.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct FolderPair {
    /// A folder as the server reports paths. Empty takes each path as the server reports it: a
    /// relative path is under the local folder, an absolute one is used as it is.
    pub server_folder: String,
    /// A canonical folder, or a document tree URI.
    pub local_folder: String,
    /// Under a document tree, the folder inside it; a mapping saved with a local prefix keeps
    /// it. Folders on the file system have it joined into `local_folder`.
    pub subfolder: String,
}

/// A source's saved pairs, and the local folders the last check did not find.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalAccess {
    pub pairs: Vec<FolderPair>,
    pub unreachable: HashSet<String>,
}

/// Where one track's file would be under a mapping, before anything looked at it.
#[derive(Clone, Debug, PartialEq)]
pub struct MappedFile {
    pub root: String,
    /// The projected path; under a document tree, the path relative to it.
    pub path: String,
    /// The size the server reports for the file.
    pub size: Option<u64>,
    /// Whether the last check found the local folder; a folder it did not find is not looked in.
    pub reachable: bool,
}

const SEPARATORS: [char; 2] = ['/', '\\'];

impl FolderPair {
    /// The part of `source_path` under the server folder, and how closely the folder matches:
    /// the longest server folder wins, a pair that takes paths as reported comes last.
    fn matches<'a>(&self, source_path: &'a str) -> Option<(usize, &'a str)> {
        let folder = self.server_folder.trim();
        if folder.is_empty() {
            return Some((0, source_path));
        }
        let trimmed = folder.trim_end_matches(SEPARATORS);
        let rest = source_path.strip_prefix(trimmed)?;
        // A folder matches whole names: `/music` does not hold `/music2`.
        if !(trimmed.is_empty() || rest.is_empty() || rest.starts_with(SEPARATORS)) {
            return None;
        }
        Some((1 + trimmed.len(), rest.trim_start_matches(SEPARATORS)))
    }

    /// Where `source_path` would be under this pair, when the pair holds it.
    pub fn project(&self, source_path: &str) -> Option<String> {
        let (_, rest) = self.matches(source_path)?;
        let as_reported = self.server_folder.trim().is_empty();
        if self.local_folder.starts_with("content:") {
            if as_reported && reported_path_is_absolute(rest) {
                return None;
            }
            let relative = Path::new(&self.subfolder).join(rest.replace('\\', "/"));
            if relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
            {
                return None;
            }
            return Some(relative.to_string_lossy().into_owned());
        }
        if as_reported && reported_path_is_absolute(rest) {
            return Some(rest.to_owned());
        }
        Some(
            Path::new(&self.local_folder)
                .join(rest.replace('\\', "/"))
                .to_string_lossy()
                .into_owned(),
        )
    }

    pub fn mapped(
        &self,
        source_path: &str,
        size: Option<u64>,
        reachable: bool,
    ) -> Option<MappedFile> {
        Some(MappedFile {
            root: self.local_folder.clone(),
            path: self.project(source_path)?,
            size,
            reachable,
        })
    }

    /// Whether the local folder is there and holds something: a share that is not mounted
    /// leaves an empty folder. This blocks on the file system.
    pub fn folder_present(&self) -> bool {
        if self.local_folder.starts_with("content:") {
            let components = (self.subfolder.split('/'))
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            return DOCUMENTS
                .get()
                .and_then(|lookup| lookup(&self.local_folder, &components))
                .is_some_and(|found| found.directory);
        }
        std::fs::read_dir(&self.local_folder).is_ok_and(|mut entries| entries.next().is_some())
    }
}

impl LocalAccess {
    /// The pair that holds `source_path`: the one with the longest server folder.
    pub fn pair(&self, source_path: &str) -> Option<&FolderPair> {
        best_pair(&self.pairs, source_path)
    }

    pub fn mapped(&self, source_path: &str, size: Option<u64>) -> Option<MappedFile> {
        let pair = self.pair(source_path)?;
        pair.mapped(
            source_path,
            size,
            !self.unreachable.contains(&pair.local_folder),
        )
    }

    /// Whether every pair's folder was found, so the source's tracks play here.
    pub fn reachable(&self) -> bool {
        !self.pairs.is_empty()
            && self
                .pairs
                .iter()
                .all(|pair| !self.unreachable.contains(&pair.local_folder))
    }
}

/// The pair of `pairs` that holds `source_path`: the one with the longest server folder.
pub fn best_pair<'a>(pairs: &'a [FolderPair], source_path: &str) -> Option<&'a FolderPair> {
    pairs
        .iter()
        .filter_map(|pair| pair.matches(source_path).map(|(rank, _)| (rank, pair)))
        .max_by_key(|(rank, _)| *rank)
        .map(|(_, pair)| pair)
}

impl MappedFile {
    /// The file when it is a regular file inside the mapped folder. A path that cannot be
    /// looked at is not there. This blocks on the file system.
    pub fn locate(&self) -> Option<LocalMediaLocation> {
        self.find().map(|(location, _)| location)
    }

    /// The file when playback may use it: located, and the size the server reports, so a
    /// different file under the same name streams instead. This blocks on the file system.
    pub fn locate_playable(&self) -> Option<LocalMediaLocation> {
        let (location, actual) = self.find()?;
        self.size
            .is_none_or(|size| actual.is_none_or(|actual| actual == size))
            .then_some(location)
    }

    fn find(&self) -> Option<(LocalMediaLocation, Option<u64>)> {
        if !self.reachable {
            return None;
        }
        if self.root.starts_with("content:") {
            let components = self.path.split('/').map(str::to_owned).collect::<Vec<_>>();
            let found = DOCUMENTS.get()?(&self.root, &components)?;
            return (!found.directory)
                .then(|| (LocalMediaLocation::Document(found.uri), found.size));
        }
        let path = std::fs::canonicalize(&self.path).ok()?;
        let metadata = std::fs::metadata(&path).ok()?;
        (path.starts_with(&self.root) && metadata.is_file())
            .then(|| (LocalMediaLocation::File(path), Some(metadata.len())))
    }
}

/// A document found under a tree.
pub struct FoundDocument {
    pub uri: String,
    pub size: Option<u64>,
    pub directory: bool,
}

/// Finds a document under a tree by its path components.
pub type DocumentLookup = fn(&str, &[String]) -> Option<FoundDocument>;

static DOCUMENTS: OnceLock<DocumentLookup> = OnceLock::new();

/// The host's document provider installs this once; without it no document tree maps.
pub fn install_document_lookup(lookup: DocumentLookup) {
    DOCUMENTS.get_or_init(|| lookup);
}

/// The server folder that maps `samples` under `local_folder`: the first sample whose file is
/// found under some ending of its path. A sample found as the server reports it needs no
/// folder. This blocks on the file system, a few lookups per sample.
pub fn guess_server_folder(local_folder: &str, samples: &[&str]) -> Option<String> {
    let found = |server_folder: &str, sample: &str| {
        FolderPair {
            server_folder: server_folder.to_owned(),
            local_folder: local_folder.to_owned(),
            subfolder: String::new(),
        }
        .mapped(sample, None, true)
        .and_then(|mapped| mapped.locate())
        .is_some()
    };
    samples.iter().find_map(|sample| {
        if found("", sample) {
            return Some(String::new());
        }
        let starts = std::iter::once(0).chain(
            sample
                .char_indices()
                .filter(|(_, character)| SEPARATORS.contains(character))
                .map(|(index, character)| index + character.len_utf8()),
        );
        starts.into_iter().find_map(|start| {
            let suffix = sample.get(start..)?.trim_start_matches(SEPARATORS);
            if suffix.is_empty() {
                return None;
            }
            let prefix = sample.get(..start)?.trim_end_matches(SEPARATORS);
            let prefix = if prefix.is_empty() {
                sample
                    .chars()
                    .next()
                    .filter(|character| SEPARATORS.contains(character))
                    .map_or_else(String::new, String::from)
            } else {
                prefix.to_owned()
            };
            (!prefix.is_empty() && found(&prefix, sample)).then_some(prefix)
        })
    })
}

/// The server folders to offer for a source: the folder its paths share, and the folders right
/// under it when there are few, each with how many paths are under it.
pub fn server_folders<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<(String, usize)> {
    const MOST_BRANCHES: usize = 12;
    let mut tree = FolderTree::default();
    for path in paths {
        tree.count += 1;
        let Some((folder, _)) = path.rsplit_once(SEPARATORS) else {
            continue;
        };
        if tree.lead.is_none() {
            let rest = path.trim_start_matches(SEPARATORS);
            tree.lead = path.get(..path.len() - rest.len()).map(str::to_owned);
            tree.separator = if path.contains('\\') && !path.contains('/') {
                '\\'
            } else {
                '/'
            };
        }
        let mut node = &mut tree.root;
        for part in folder.split(SEPARATORS).filter(|part| !part.is_empty()) {
            node = node.children.entry(part.to_owned()).or_default();
            node.count += 1;
        }
    }
    let base = tree.descend(String::new(), &tree.root, tree.count);
    let mut folders = vec![(
        if base.0.is_empty() {
            tree.lead.clone().unwrap_or_default()
        } else {
            base.0.clone()
        },
        base.2,
    )];
    if base.1.children.len() <= MOST_BRANCHES {
        for (name, child) in &base.1.children {
            folders.push((tree.join(&base.0, name), child.count));
        }
    }
    folders
}

#[derive(Default)]
struct FolderNode {
    count: usize,
    children: BTreeMap<String, FolderNode>,
}

#[derive(Default)]
struct FolderTree {
    root: FolderNode,
    count: usize,
    /// The separators the paths start with, when they are absolute.
    lead: Option<String>,
    separator: char,
}

impl FolderTree {
    fn join(&self, base: &str, name: &str) -> String {
        if base.is_empty() {
            format!("{}{name}", self.lead.as_deref().unwrap_or_default())
        } else {
            format!("{base}{}{name}", self.separator)
        }
    }

    /// Down a chain of single folders that hold every path, to where the paths branch.
    fn descend<'a>(
        &self,
        mut path: String,
        mut node: &'a FolderNode,
        count: usize,
    ) -> (String, &'a FolderNode, usize) {
        while let Some((name, child)) = node.children.iter().next()
            && node.children.len() == 1
            && child.count == count
        {
            path = self.join(&path, name);
            node = child;
        }
        (path, node, count)
    }
}

pub fn reported_path_is_absolute(value: &str) -> bool {
    Path::new(value).is_absolute()
        || value.as_bytes().get(1) == Some(&b':')
        || value.starts_with("\\\\")
}

/// The pairs a mapping saved before pairs becomes: its root and local prefix are the local
/// folder, its server prefix the server folder.
pub fn legacy_pair(
    root: &str,
    server_prefix: Option<&str>,
    local_prefix: Option<&str>,
) -> FolderPair {
    let local_prefix = local_prefix.map(str::trim).unwrap_or_default();
    let server_folder = server_prefix.map(str::trim).unwrap_or_default().to_owned();
    if root.starts_with("content:") {
        return FolderPair {
            server_folder,
            local_folder: root.to_owned(),
            subfolder: local_prefix.trim_matches(SEPARATORS).to_owned(),
        };
    }
    let mut local_folder = PathBuf::from(root);
    if !local_prefix.is_empty() {
        local_folder.push(local_prefix);
    }
    FolderPair {
        server_folder,
        local_folder: local_folder.to_string_lossy().into_owned(),
        subfolder: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(server: &str, local: &str) -> FolderPair {
        FolderPair {
            server_folder: server.into(),
            local_folder: local.into(),
            subfolder: String::new(),
        }
    }

    #[test]
    fn each_path_resolves_through_its_longest_server_folder() {
        let pairs = [
            pair("/data", "/mnt/nas"),
            pair("/data/music", "/home/me/Music"),
            pair("/data/books", "/mnt/books"),
        ];
        let project = |path| best_pair(&pairs, path).and_then(|pair| pair.project(path));
        assert_eq!(
            project("/data/music/A/x.flac").as_deref(),
            Some("/home/me/Music/A/x.flac")
        );
        assert_eq!(
            project("/data/books/B/y.mp3").as_deref(),
            Some("/mnt/books/B/y.mp3")
        );
        assert_eq!(
            project("/data/other/z.flac").as_deref(),
            Some("/mnt/nas/other/z.flac")
        );
        // A folder holds whole names only.
        assert_eq!(
            project("/data/musicvideos/v.mkv").as_deref(),
            Some("/mnt/nas/musicvideos/v.mkv")
        );
        assert_eq!(project("/elsewhere/a.flac"), None);
        // Windows servers report backslashes.
        let windows = [pair(r"D:\Music", "/mnt/music")];
        assert_eq!(
            best_pair(&windows, r"D:\Music\A\x.flac")
                .and_then(|pair| pair.project(r"D:\Music\A\x.flac"))
                .as_deref(),
            Some("/mnt/music/A/x.flac")
        );
    }

    #[test]
    fn a_pair_without_a_server_folder_takes_paths_as_reported() {
        let pairs = [pair("", "/srv/music")];
        let project = |path| best_pair(&pairs, path).and_then(|pair| pair.project(path));
        assert_eq!(
            project("Artist/x.flac").as_deref(),
            Some("/srv/music/Artist/x.flac")
        );
        assert_eq!(
            project("/srv/music/Artist/x.flac").as_deref(),
            Some("/srv/music/Artist/x.flac")
        );
    }

    #[test]
    fn server_folders_offer_where_libraries_branch() {
        let paths = [
            "/data/music/A/1.flac",
            "/data/music/B/2.flac",
            "/data/books/C/3.mp3",
        ];
        assert_eq!(
            server_folders(paths),
            [
                ("/data".to_owned(), 3),
                ("/data/books".to_owned(), 1),
                ("/data/music".to_owned(), 2),
            ]
        );
        assert_eq!(
            server_folders([
                "/media/music/Artist/Album/1.flac",
                "/media/music/Artist/Album/2.flac"
            ])[0],
            ("/media/music/Artist/Album".to_owned(), 2)
        );
        assert_eq!(
            server_folders(["Artist/1.flac", "Other/2.flac"])[0],
            (String::new(), 2)
        );
    }

    #[test]
    fn a_mapping_saved_with_prefixes_becomes_one_pair() {
        assert_eq!(
            legacy_pair("/mnt/drive", Some("/music"), Some("Music")),
            pair("/music", "/mnt/drive/Music")
        );
        assert_eq!(
            legacy_pair("content://tree/primary%3A", None, Some("/Music/")),
            FolderPair {
                server_folder: String::new(),
                local_folder: "content://tree/primary%3A".into(),
                subfolder: "Music".into(),
            }
        );
        assert_eq!(
            legacy_pair("content://tree/primary%3A", None, Some("Music"))
                .project("Artist/x.flac")
                .as_deref(),
            Some("Music/Artist/x.flac")
        );
    }
}
