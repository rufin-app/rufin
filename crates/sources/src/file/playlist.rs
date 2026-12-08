//! One reader for a playlist file's entries, on every client. An entry names a file by its
//! place on storage, as other players write it.
use std::io::BufReader;
use std::path::{Path, PathBuf};

use super::{documents, local, media};
use crate::{SourceError, SourceResult};

#[derive(Clone, Debug)]
struct Folder {
    place: PathBuf,
    uri: String,
    root: String,
    prefix: String,
}

/// The library's document folders by where they are on the device's storage. Android grants
/// no reading by path, so an entry that names a place there is the file a folder holds.
#[derive(Clone, Debug, Default)]
pub struct PlaylistFolders(Vec<Folder>);

impl PlaylistFolders {
    /// Asks the device where each folder is. This blocks.
    pub fn of(roots: &[crate::DocumentRoot]) -> Self {
        let mut folders = Vec::new();
        for root in roots {
            let mut folder = |place: PathBuf, prefix| {
                folders.push(Folder {
                    place,
                    uri: root.uri.clone(),
                    root: root.location(),
                    prefix,
                });
            };
            let places = documents::document_folder_places(&root.uri).unwrap_or_default();
            if places.is_empty() {
                // A provider that tells no place: the folder's files are still beside each other.
                folder(Path::new("/rufin-document").join(&root.id), String::new());
            }
            for place in places {
                folder(place.path.into(), place.prefix);
            }
        }
        Self(folders)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Where the document at `uri` is. This blocks.
    pub fn place(&self, uri: &str) -> Option<PathBuf> {
        let roots = self
            .0
            .iter()
            .map(|folder| folder.uri.as_str())
            .collect::<Vec<_>>();
        match documents::document_place(uri, &roots).ok()? {
            documents::DocumentPlace::Storage(path) => Some(path.into()),
            documents::DocumentPlace::Under { root, names } => {
                let folder = self.0.iter().find(|folder| folder.uri == root)?;
                Some(
                    names
                        .iter()
                        .fold(folder.place.clone(), |place, name| place.join(name)),
                )
            }
            documents::DocumentPlace::Unknown => None,
        }
    }

    /// Where the folder listed under `root` has the path `relative`.
    pub(crate) fn place_in(&self, root: &str, relative: &str) -> Option<PathBuf> {
        self.0.iter().find_map(|folder| {
            if folder.root != root {
                return None;
            }
            let relative = if folder.prefix.is_empty() {
                relative
            } else {
                relative.strip_prefix(&folder.prefix)?.strip_prefix('/')?
            };
            Some(folder.place.join(relative))
        })
    }

    /// The place of a file a playlist names by its library address, which a saved playlist
    /// holds for a folder whose provider tells no place on storage.
    fn address_place(&self, uri: &str) -> Option<PathBuf> {
        let uri = url::Url::parse(uri).ok()?;
        let relative = percent_encoding::percent_decode_str(uri.path())
            .decode_utf8()
            .ok()?;
        self.place_in(
            &format!("rufin-document://{}/", uri.host_str()?),
            &documents::display_path(relative.trim_start_matches('/')),
        )
    }

    /// The library places, a root and a path under it, of the folders that reach `place`.
    /// This blocks.
    pub(crate) fn locate(&self, place: &Path) -> Vec<(String, String)> {
        if self.0.is_empty() {
            return Vec::new();
        }
        // /sdcard is a link to the primary volume; a file that is gone still has its place.
        let place = place
            .ancestors()
            .find_map(|ancestor| {
                let rest = place.strip_prefix(ancestor).ok()?;
                let real = std::fs::canonicalize(ancestor).ok()?;
                Some(if rest.as_os_str().is_empty() {
                    real
                } else {
                    real.join(rest)
                })
            })
            .unwrap_or_else(|| place.to_owned());
        self.0
            .iter()
            .filter_map(|folder| {
                let mut rest = place.components();
                for part in folder.place.components() {
                    // Android's storage ignores case.
                    if !rest
                        .next()?
                        .as_os_str()
                        .eq_ignore_ascii_case(part.as_os_str())
                    {
                        return None;
                    }
                }
                let relative = rest.as_path().to_str().filter(|path| !path.is_empty())?;
                Some((
                    folder.root.clone(),
                    if folder.prefix.is_empty() {
                        relative.to_owned()
                    } else {
                        format!("{}/{relative}", folder.prefix)
                    },
                ))
            })
            .collect()
    }

    /// The document the library holds at `place`.
    pub async fn document_at(
        &self,
        catalog: &library::Catalog,
        place: &Path,
    ) -> SourceResult<Option<String>> {
        let (folders, place) = (self.clone(), place.to_owned());
        let places = tokio::task::spawn_blocking(move || folders.locate(&place))
            .await
            .map_err(other)?;
        Ok(held_files(catalog, &[places])
            .await?
            .pop()
            .into_iter()
            .flatten()
            .find_map(|file| library::document_access_uri(&file.path)))
    }
}

/// What the library holds at each entry's places, as `PlaylistFolders::locate` gives them.
pub(crate) async fn held_files(
    catalog: &library::Catalog,
    held: &[Vec<(String, String)>],
) -> SourceResult<Vec<Vec<library::FileAt>>> {
    let mut files = catalog
        .files_at(&held.iter().flatten().cloned().collect::<Vec<_>>())
        .await?
        .into_iter();
    Ok(held
        .iter()
        .map(|places| files.by_ref().take(places.len()).flatten().collect())
        .collect())
}

/// A playlist file read by path. Entries name files in host coordinates, as track identities
/// do; each is read through the library folder (`roots`) that holds it, which is the only
/// access a sandbox has.
pub async fn import_local_playlist_file(
    catalog: &library::Catalog,
    path: &Path,
    roots: &[PathBuf],
    target: Option<library::PlaylistKey>,
    recognize: impl Fn(&str) -> Option<String>,
) -> SourceResult<library::PlaylistImportReport> {
    let path = path.to_owned();
    import(
        catalog,
        move || {
            let input = std::fs::File::open(&path).map_err(other)?;
            let document = library::PlaylistFile::read(BufReader::new(input), &path)?;
            Ok((document, path, PlaylistFolders::default()))
        },
        roots.to_vec(),
        target,
        recognize,
    )
    .await
}

/// A playlist document the user picked, read where it is on the device's storage; `roots`
/// are the library's document folders.
pub async fn import_document_playlist_file(
    catalog: &library::Catalog,
    uri: &str,
    roots: &[crate::DocumentRoot],
    target: Option<library::PlaylistKey>,
    recognize: impl Fn(&str) -> Option<String>,
) -> SourceResult<library::PlaylistImportReport> {
    let (uri, roots) = (uri.to_owned(), roots.to_vec());
    import(
        catalog,
        move || {
            let name = crate::stat_document(&uri)?.name;
            let format = library::PlaylistFormat::from_path(Path::new(&name))
                .ok_or(SourceError::InvalidRequest("Unsupported playlist format"))?;
            let folders = PlaylistFolders::of(&roots);
            // A document with no known place has no folder its entries are relative to.
            let place = folders.place(&uri).unwrap_or_else(|| name.into());
            let input = crate::open_document_input(&uri)?;
            let document = library::PlaylistFile::read_as(BufReader::new(input), &place, format)?;
            Ok((document, place, folders))
        },
        Vec::new(),
        target,
        recognize,
    )
    .await
}

/// A playlist file one of the library's document folders (`roots`) holds, at `path` there.
pub(crate) async fn import_folder_playlist_file(
    catalog: &library::Catalog,
    folder: &crate::file::remote::FileSource,
    path: &str,
    roots: Vec<crate::DocumentRoot>,
    target: Option<library::PlaylistKey>,
) -> SourceResult<library::PlaylistImportReport> {
    let root = folder.location("")?;
    let relative = documents::display_path(path);
    let copy = tempfile::NamedTempFile::new().map_err(other)?;
    folder
        .copy_file(path, copy.path())
        .await?
        .ok_or(SourceError::NotFound)?;
    import(
        catalog,
        move || {
            let folders = PlaylistFolders::of(&roots);
            let place = folders
                .place_in(&root, &relative)
                .ok_or(SourceError::NotFound)?;
            let input = std::fs::File::open(copy.path()).map_err(other)?;
            let document = library::PlaylistFile::read(BufReader::new(input), &place)?;
            Ok((document, place, folders))
        },
        Vec::new(),
        target,
        |_| None,
    )
    .await
}

/// Imports the playlist `open` reads, with its place on storage and the document folders. An
/// entry a document folder holds is the library's track of that file; any other file is read
/// where it is, and one that cannot be stays in the playlist as its place.
async fn import(
    catalog: &library::Catalog,
    open: impl FnOnce() -> SourceResult<(library::PlaylistFile, PathBuf, PlaylistFolders)>
    + Send
    + 'static,
    roots: Vec<PathBuf>,
    target: Option<library::PlaylistKey>,
    recognize: impl Fn(&str) -> Option<String>,
) -> SourceResult<library::PlaylistImportReport> {
    let (mut document, place, mut locators, files, held) = tokio::task::spawn_blocking(move || {
        let (mut document, place, folders) = open()?;
        if target.is_none() {
            document.identity = None;
        }
        let mut worker = media::Worker::default();
        let mut locators = Vec::new();
        let mut files = Vec::new();
        let mut held = Vec::new();
        let base = library::playlist_base(&place);
        let entries = std::mem::take(&mut document.entries);
        for mut entry in entries {
            let Some(uri) = library::playlist_locator(&entry.locator, &base) else {
                document.entries.push(entry);
                continue;
            };
            let content = uri.starts_with("content:");
            let host = if content {
                crate::document_host_path(&uri)
                    .ok()
                    .flatten()
                    .map(PathBuf::from)
            } else if uri.starts_with("rufin-document:") {
                folders.address_place(&uri)
            } else {
                library::file_media_path(&uri)
            };
            let places = host
                .as_ref()
                .map(|host| folders.locate(host))
                .unwrap_or_default();
            if let Some(host) = host.as_ref().filter(|_| !places.is_empty()) {
                // Its place, until the library tells which track that is.
                if let Ok(uri) = url::Url::from_file_path(host) {
                    entry.locator = uri.into();
                }
                held.push((document.entries.len(), places));
                document.entries.push(entry);
                continue;
            }
            if content {
                // A document outside the folders plays through its own grant.
                if let Ok(found) = crate::stat_document(&uri) {
                    let media_uri = library::document_media_uri(&found.native_id);
                    locators.push(library::LocalLocatorWrite {
                        source_id: None,
                        media_uri: media_uri.clone(),
                        origin: "import".into(),
                        path: found.uri.clone(),
                        root: found.uri.clone(),
                        relative_path: found.name,
                        access_uri: found.uri,
                    });
                    entry.locator = media_uri;
                }
                document.entries.push(entry);
                continue;
            }
            let Some(host) = host else {
                document.entries.push(entry);
                continue;
            };
            let access =
                local::local_file_location(&roots, &host).map_or(host, |(_, access)| access);
            let Ok(metadata) = access.metadata() else {
                document.entries.push(entry);
                continue;
            };
            if !metadata.is_file() {
                document.entries.push(entry);
                continue;
            }
            match local::media::read_media(&mut worker, access.clone(), None) {
                media::MediaRead::Accepted(track) => {
                    let canonical = track.track.media_uri.expect("local media identity");
                    let access = std::fs::canonicalize(&access).unwrap_or(access);
                    #[cfg(unix)]
                    let (device_id, inode) = {
                        use std::os::unix::fs::MetadataExt;
                        (
                            i64::try_from(metadata.dev()).ok(),
                            i64::try_from(metadata.ino()).ok(),
                        )
                    };
                    #[cfg(not(unix))]
                    let (device_id, inode) = (None, None);
                    files.push((
                        canonical.clone(),
                        access.to_string_lossy().into_owned(),
                        device_id,
                        inode,
                    ));
                    locators.extend(local::media::local_access_locator(&canonical, &access));
                    entry.locator = canonical;
                    document.entries.push(entry);
                }
                media::MediaRead::Rejected => document.skipped += 1,
                media::MediaRead::Unreadable | media::MediaRead::Deferred => {
                    document.entries.push(entry);
                }
            }
        }
        Ok::<_, SourceError>((document, place, locators, files, held))
    })
    .await
    .map_err(other)??;
    let places = held
        .iter()
        .map(|(_, places)| places.clone())
        .collect::<Vec<_>>();
    let mut rejected = std::collections::HashSet::new();
    for ((index, _), found) in held.iter().zip(held_files(catalog, &places).await?) {
        if let Some(track) = found.iter().find_map(|file| file.track.clone()) {
            document.entries[*index].locator = track;
        } else if found.iter().any(|file| file.rejected) {
            rejected.insert(*index);
        }
    }
    if !rejected.is_empty() {
        document.skipped += rejected.len() as u64;
        let mut index = 0;
        document.entries.retain(|_| {
            index += 1;
            !rejected.contains(&(index - 1))
        });
    }
    let resolved = catalog
        .equivalent_local_file_uris(&files)
        .await?
        .into_iter()
        .collect::<std::collections::HashMap<_, _>>();
    for locator in &mut locators {
        if let Some(canonical) = resolved.get(&locator.media_uri) {
            locator.media_uri = canonical.clone();
        }
        catalog.upsert_local_locator(locator).await?;
    }
    for entry in &mut document.entries {
        if let Some(canonical) = resolved.get(&entry.locator) {
            entry.locator = canonical.clone();
        }
    }
    catalog
        .import_playlist_document(document, &place, target, recognize)
        .await
        .map_err(Into::into)
}

fn other(error: impl std::fmt::Display) -> SourceError {
    SourceError::Other(error.to_string())
}

pub fn playlist_file_revision(path: &Path) -> std::io::Result<String> {
    let metadata = std::fs::metadata(path)?;
    let modified = metadata
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    Ok(format!("{}:{modified}", metadata.len()))
}

/// Missing and unreadable media stay in playlists. Only a positive non-audio
/// result from the existing scanner rejects a readable file.
pub fn playlist_file_is_non_audio(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    matches!(
        local::media::read_media(&mut media::Worker::default(), path.to_owned(), None),
        media::MediaRead::Rejected
    )
}
