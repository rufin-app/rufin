//! Document providers keep their own opaque identifiers and file handles.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde::{Deserialize, Serialize};

use crate::{SourceError, SourceResult};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[cfg_attr(feature = "bindings", derive(uniffi::Record))]
pub struct DocumentRoot {
    pub id: String,
    pub uri: String,
    pub name: String,
}

impl DocumentRoot {
    pub fn new(uri: impl Into<String>, name: impl Into<String>) -> SourceResult<Self> {
        let mut id = [0_u8; 16];
        getrandom::fill(&mut id).map_err(|error| SourceError::Other(error.to_string()))?;
        Ok(Self {
            id: id.iter().map(|byte| format!("{byte:02x}")).collect(),
            uri: uri.into(),
            name: name.into(),
        })
    }

    /// The library root the folder's files are listed under.
    pub fn location(&self) -> String {
        format!("rufin-document://{}/", self.id)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct DocumentEntry {
    pub uri: String,
    pub native_id: String,
    /// A folder's listing names its files without the lookup `document_identities` makes.
    #[serde(default)]
    pub provisional: bool,
    pub name: String,
    /// The folder of a file in the device's media collection, whose listing is flat.
    #[serde(default)]
    pub folder: Option<String>,
    pub directory: bool,
    pub mime_type: String,
    pub size: Option<u64>,
    pub revision: Option<String>,
    /// The last modification, in milliseconds since the Unix epoch.
    #[serde(default)]
    pub modified: Option<i64>,
    pub writable: bool,
    pub deletable: bool,
    pub can_create: bool,
}

impl DocumentEntry {
    /// The last modification in nanoseconds since the Unix epoch, as a listing stores it;
    /// zero when the provider gives none.
    pub(crate) fn modified_ns(&self) -> i64 {
        self.modified
            .filter(|modified| *modified > 0)
            .and_then(|modified| modified.checked_mul(1_000_000))
            .unwrap_or_default()
    }
}

#[derive(Deserialize, Serialize)]
pub struct DocumentPage {
    pub entries: Vec<DocumentEntry>,
    pub next: Option<u64>,
}

/// The host owns ContentResolver calls and seekable views of asset descriptors.
pub trait DocumentHost: Send + Sync {
    fn request(&self, request: &str) -> SourceResult<String>;
    fn read(&self, handle: u64, offset: u64, length: u32) -> SourceResult<Vec<u8>>;
    fn close(&self, handle: u64);
}

static HOST: OnceLock<Arc<dyn DocumentHost>> = OnceLock::new();

pub fn install_document_host(host: Arc<dyn DocumentHost>) {
    HOST.get_or_init(|| host);
    library::install_document_lookup(|root, components| {
        find_document(root, components)
            .ok()
            .flatten()
            .filter(|entry| !entry.directory)
            .map(|entry| (entry.uri, entry.size))
    });
}

fn host() -> SourceResult<&'static Arc<dyn DocumentHost>> {
    HOST.get().ok_or(SourceError::InvalidRequest(
        "Document access is unavailable on this host",
    ))
}

fn request<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> SourceResult<T> {
    let response = host()?.request(&value.to_string())?;
    let value: serde_json::Value = serde_json::from_str(&response)?;
    if let Some(error) = value.get("error").and_then(serde_json::Value::as_str) {
        return Err(
            match value.get("status").and_then(serde_json::Value::as_u64) {
                Some(404) => SourceError::NotFound,
                Some(401 | 403) => SourceError::Auth(error.into()),
                Some(status) => SourceError::Server {
                    status: status as u16,
                    message: error.into(),
                },
                None => SourceError::Other(error.into()),
            },
        );
    }
    Ok(serde_json::from_value(value)?)
}

pub fn stat_document(uri: &str) -> SourceResult<DocumentEntry> {
    request(serde_json::json!({"op":"stat", "uri":uri}))
}

pub fn document_identity(uri: &str) -> SourceResult<String> {
    #[derive(Deserialize)]
    struct Identity {
        native_id: String,
    }
    request::<Identity>(serde_json::json!({"op":"identity", "uri":uri}))
        .map(|identity| identity.native_id)
}

/// The identities of files a listing under `root` named provisionally, in their order.
pub(crate) fn document_identities(root: &str, uris: &[String]) -> SourceResult<Vec<String>> {
    #[derive(Deserialize)]
    struct Identities {
        native_ids: Vec<String>,
    }
    request::<Identities>(serde_json::json!({"op":"identities", "uri":root, "documents":uris}))
        .map(|identities| identities.native_ids)
}

/// The version of the device's media collection, which changes when it numbers its files
/// anew; a host without one has none.
pub(crate) fn media_version() -> SourceResult<Option<String>> {
    #[derive(Deserialize)]
    struct Version {
        version: Option<String>,
    }
    request::<Version>(serde_json::json!({"op":"media_version", "uri":""}))
        .map(|version| version.version)
}

pub fn read_document_prefix(uri: &str, length: u32) -> SourceResult<Vec<u8>> {
    use base64::Engine;
    #[derive(Deserialize)]
    struct Prefix {
        bytes: String,
    }
    let prefix: Prefix = request(serde_json::json!({"op":"prefix", "uri":uri, "length":length}))?;
    base64::engine::general_purpose::STANDARD
        .decode(prefix.bytes)
        .map_err(|error| SourceError::Other(error.to_string()))
}

#[derive(Deserialize)]
struct Place {
    path: Option<String>,
    root: Option<String>,
    #[serde(default)]
    names: Vec<String>,
}

/// Where a document is on the device's storage, as other players name it; none when its
/// provider does not tell.
pub fn document_host_path(uri: &str) -> SourceResult<Option<String>> {
    request::<Place>(serde_json::json!({"op":"place", "uri":uri})).map(|place| place.path)
}

/// Where a document is: on the device's storage, or, for a provider that tells no place
/// there, the names that lead to it from the one of the folders `roots` that holds it.
pub(crate) fn document_place(uri: &str, roots: &[&str]) -> SourceResult<DocumentPlace> {
    let place: Place = request(serde_json::json!({"op":"place", "uri":uri, "roots":roots}))?;
    Ok(match (place.path, place.root) {
        (Some(path), _) => DocumentPlace::Storage(path),
        (None, Some(root)) => DocumentPlace::Under {
            root,
            names: place.names,
        },
        (None, None) => DocumentPlace::Unknown,
    })
}

pub(crate) enum DocumentPlace {
    Storage(String),
    Under { root: String, names: Vec<String> },
    Unknown,
}

/// A place on the device's storage where a library folder lists files, and what the folder's
/// paths start with there: the media collection is on every volume, under the volume's name.
#[derive(Deserialize)]
pub(crate) struct FolderPlace {
    pub path: String,
    pub prefix: String,
}

pub(crate) fn document_folder_places(root: &str) -> SourceResult<Vec<FolderPlace>> {
    #[derive(Deserialize)]
    struct Places {
        places: Vec<FolderPlace>,
    }
    request::<Places>(serde_json::json!({"op":"places", "uri":root})).map(|places| places.places)
}

/// What leaves the folder at document `uri` out of the library folder among `roots` that
/// holds it: the folder under that root's location, by its names. None when no root holds it
/// or `uri` is a root itself. This asks the device.
pub fn document_excluded_folder(roots: &[DocumentRoot], uri: &str) -> SourceResult<Option<String>> {
    let uris = roots
        .iter()
        .map(|root| root.uri.as_str())
        .collect::<Vec<_>>();
    let (root, inside) = match document_place(uri, &uris)? {
        DocumentPlace::Under { root, names } => {
            let Some(root) = roots.iter().find(|candidate| candidate.uri == root) else {
                return Ok(None);
            };
            (root, names.join("/"))
        }
        DocumentPlace::Storage(path) => {
            let mut held = None;
            for root in roots {
                let Some(folder) = document_host_path(&root.uri)? else {
                    continue;
                };
                if let Ok(inside) = Path::new(&path).strip_prefix(&folder) {
                    held = Some((root, inside.to_string_lossy().into_owned()));
                    break;
                }
            }
            let Some(held) = held else {
                return Ok(None);
            };
            held
        }
        DocumentPlace::Unknown => return Ok(None),
    };
    Ok((!inside.is_empty()).then(|| format!("{}{inside}", root.location())))
}

/// Where a document folder is, as the device names its storage: "SD card/Music".
pub fn document_label(uri: &str) -> SourceResult<String> {
    #[derive(Deserialize)]
    struct Label {
        label: String,
    }
    request::<Label>(serde_json::json!({"op":"label", "uri":uri})).map(|label| label.label)
}

pub fn document_root(uri: &str) -> SourceResult<DocumentRoot> {
    request(serde_json::json!({"op":"root", "uri":uri}))
}

/// Whether the document tree `outer` holds the tree `inner`; false when the provider cannot tell.
pub fn document_holds(outer: &str, inner: &str) -> SourceResult<bool> {
    #[derive(Deserialize)]
    struct Holds {
        holds: bool,
    }
    request::<Holds>(serde_json::json!({"op":"holds", "uri":outer, "inner":inner}))
        .map(|holds| holds.holds)
}

pub fn list_documents(uri: &str, offset: u64) -> SourceResult<DocumentPage> {
    request(serde_json::json!({"op":"list", "uri":uri, "offset":offset}))
}

pub fn find_document_child(parent: &str, name: &str) -> SourceResult<Option<DocumentEntry>> {
    #[derive(Deserialize)]
    struct Child {
        entry: Option<DocumentEntry>,
    }
    request::<Child>(serde_json::json!({"op":"child", "uri":parent, "name":name}))
        .map(|child| child.entry)
}

pub fn find_document(root: &str, components: &[String]) -> SourceResult<Option<DocumentEntry>> {
    let mut entry = match stat_document(root) {
        Ok(entry) => entry,
        Err(SourceError::NotFound) => return Ok(None),
        Err(error) => return Err(error),
    };
    for name in components {
        let Some(child) = find_document_child(&entry.uri, name)? else {
            return Ok(None);
        };
        entry = child;
    }
    Ok(Some(entry))
}

pub(crate) fn save_mapped_artwork(
    locator: &library::LocalLocatorWrite,
    edit: Option<&crate::ArtworkEdit>,
    previous_artist: Option<&str>,
    next_artist: Option<&str>,
) -> Result<bool, crate::SourceMetadataError> {
    let failure = |error: SourceError| crate::SourceMetadataError::Write(error.to_string());
    let parent = locator
        .relative_path
        .rsplit_once('/')
        .map_or("", |(parent, _)| parent);
    let directory = find_document(
        &locator.root,
        &parent
            .split('/')
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    )
    .map_err(failure)?
    .ok_or(crate::SourceMetadataError::Unavailable)?;
    let mut current: Option<DocumentEntry> = None;
    let rank = |name: &str| {
        previous_artist.map_or_else(
            || super::artwork::image_rank(name),
            |artist| super::artwork::artist_image_rank_for(name, artist, false),
        )
    };
    let mut offset = 0;
    loop {
        let page = list_documents(&directory.uri, offset).map_err(failure)?;
        for entry in page.entries {
            if !entry.directory
                && rank(&entry.name)
                    < current
                        .as_ref()
                        .map_or(usize::MAX, |current| rank(&current.name))
            {
                current = Some(entry);
            }
        }
        let Some(next) = page.next else {
            break;
        };
        offset = next;
    }
    let Some(edit) = edit else {
        if let Some(current) = current
            && let Some(name) = next_artist
        {
            let extension = Path::new(&current.name)
                .extension()
                .and_then(|part| part.to_str())
                .unwrap_or("jpg");
            let filename = super::metadata::folder_artwork_filename(
                Some(std::ffi::OsStr::new(&current.name)),
                Some(name),
                extension,
            );
            if filename.to_string_lossy() != current.name {
                rename_document(&current.uri, &filename.to_string_lossy()).map_err(failure)?;
                return Ok(true);
            }
        }
        return Ok(false);
    };
    let crate::ArtworkChange::Replace(image) = &edit.change else {
        if let Some(current) = current {
            delete_document(&current.uri).map_err(failure)?;
            return Ok(true);
        }
        return Ok(false);
    };
    let extension = super::metadata::artwork_extension(image)?;
    let filename = super::metadata::folder_artwork_filename(
        current
            .as_ref()
            .map(|entry| std::ffi::OsStr::new(&entry.name)),
        next_artist.or(previous_artist),
        extension,
    );
    let file = tempfile::NamedTempFile::new()
        .map_err(|error| crate::SourceMetadataError::Write(error.to_string()))?;
    std::fs::write(file.path(), &image.bytes)
        .map_err(|error| crate::SourceMetadataError::Write(error.to_string()))?;
    if let Some(current) = current
        .as_ref()
        .filter(|current| current.name == filename.to_string_lossy())
    {
        save_document(&current.uri, file.path(), current.revision.as_deref()).map_err(failure)?;
    } else {
        create_document(
            &directory.uri,
            &filename.to_string_lossy(),
            image
                .content_type
                .as_deref()
                .unwrap_or("application/octet-stream"),
            file.path(),
        )
        .map_err(failure)?;
        if let Some(current) = current {
            delete_document(&current.uri).map_err(|error| {
                crate::SourceMetadataError::PartiallySaved {
                    reason: error.to_string(),
                }
            })?;
        }
    }
    Ok(true)
}

pub fn create_document_directories(
    root: &str,
    components: &[String],
) -> SourceResult<DocumentEntry> {
    let mut entry = stat_document(root)?;
    for name in components {
        entry = match find_document_child(&entry.uri, name)? {
            Some(child) => child,
            None => create_document_directory(&entry.uri, name)?,
        };
        if !entry.directory {
            return Err(SourceError::InvalidRequest(
                "A document occupies the requested folder",
            ));
        }
    }
    Ok(entry)
}

pub fn save_document(
    uri: &str,
    source: &Path,
    expected_revision: Option<&str>,
) -> SourceResult<()> {
    request::<serde_json::Value>(
        serde_json::json!({"op":"save", "uri":uri, "source":source, "revision":expected_revision}),
    )?;
    Ok(())
}

pub fn create_document(
    parent: &str,
    name: &str,
    mime_type: &str,
    source: &Path,
) -> SourceResult<DocumentEntry> {
    request(
        serde_json::json!({"op":"create", "uri":parent, "name":name, "mime_type":mime_type, "source":source}),
    )
}

pub fn create_document_directory(parent: &str, name: &str) -> SourceResult<DocumentEntry> {
    request(serde_json::json!({"op":"mkdir", "uri":parent, "name":name}))
}

pub fn rename_document(uri: &str, name: &str) -> SourceResult<DocumentEntry> {
    request(serde_json::json!({"op":"rename", "uri":uri, "name":name}))
}

pub fn delete_document(uri: &str) -> SourceResult<()> {
    request::<serde_json::Value>(serde_json::json!({"op":"delete", "uri":uri}))?;
    Ok(())
}

pub fn copy_document(uri: &str, destination: &Path) -> SourceResult<()> {
    request::<serde_json::Value>(
        serde_json::json!({"op":"copy", "uri":uri, "destination":destination}),
    )?;
    Ok(())
}

pub async fn read_document_track_reference(
    uri: &str,
) -> SourceResult<Option<library::TrackReference>> {
    let (_, read) = read_document_media(uri, crate::LOCAL_LIBRARY_SOURCE_ID).await?;
    Ok(match read {
        crate::file::media::MediaRead::Accepted(track) => {
            Some(crate::file::media::track_reference(*track, uri.to_owned()))
        }
        _ => None,
    })
}

pub(crate) async fn read_document_media(
    uri: &str,
    source_id: &str,
) -> SourceResult<(DocumentEntry, crate::file::media::MediaRead)> {
    let server = document_input(uri).await?;
    let mut input = crate::file::remote::reader::FileReader::open(&server, "", "", uri).await?;
    let playback_uri = input.uri().to_owned();
    let uri = uri.to_owned();
    let source_id = crate::SourceId::new(source_id);
    tokio::task::spawn_blocking(move || {
        let entry = stat_document(&uri)?;
        let mut worker = crate::file::media::Worker::default();
        let mut read = crate::file::media::read_media_input(
            &mut worker,
            entry.name.clone().into(),
            &mut input,
            &playback_uri,
            None,
        );
        if let crate::file::media::MediaRead::Accepted(track) = &mut read {
            track.local_artwork = track
                .picture_index
                .and_then(|index| u32::try_from(index).ok())
                .map(|picture_index| crate::LocalImageRef::Embedded {
                    source_id,
                    path: entry.uri.clone(),
                    revision: entry.revision.clone().unwrap_or_default(),
                    picture_index,
                });
        }
        Ok((entry, read))
    })
    .await
    .map_err(|error| SourceError::Other(error.to_string()))?
}

pub async fn read_document_image(uri: &str, picture_index: u32) -> SourceResult<crate::ImageBytes> {
    let server = document_input(uri).await?;
    let mut input = crate::file::remote::reader::FileReader::open(&server, "", "", uri).await?;
    let playback_uri = input.uri().to_owned();
    tokio::task::spawn_blocking(move || {
        crate::file::artwork::read_image_input(
            &mut crate::file::discovery::Reader::default(),
            &mut input,
            &playback_uri,
            picture_index,
        )
    })
    .await
    .map_err(|error| SourceError::Other(error.to_string()))?
}

/// The stream a decoder reads of a document in `format`, as the scan found it.
pub async fn resolve_document_stream(
    uri: &str,
    format: Option<&str>,
) -> SourceResult<audio_processing::ResolvedStream> {
    document_input(uri)
        .await?
        .decoder_stream("", "", uri, format)
        .await
}

async fn document_input(
    uri: &str,
) -> SourceResult<Arc<crate::file::remote::input::FileInputServer>> {
    let access = Arc::new(DocumentAccess::new(DocumentRoot::new(uri, "")?));
    crate::file::remote::input::FileInputServer::start(
        crate::file::remote::input::FileInput::Documents(access),
    )
    .await
}

pub struct DocumentReader {
    lease: Arc<DocumentLease>,
    position: u64,
}

pub fn open_document_input(uri: &str) -> SourceResult<DocumentReader> {
    Ok(DocumentReader::new(Arc::new(DocumentLease::open(uri)?)))
}

impl DocumentReader {
    pub(crate) fn new(lease: Arc<DocumentLease>) -> Self {
        Self { lease, position: 0 }
    }
}

impl Read for DocumentReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let size = (buffer.len() as u64)
            .min(self.lease.length.saturating_sub(self.position))
            .min(65536) as u32;
        if size == 0 {
            return Ok(0);
        }
        let bytes = self
            .lease
            .read(self.position, size)
            .map_err(std::io::Error::other)?;
        if bytes.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Document ended before its reported length",
            ));
        }
        let size = bytes.len();
        buffer[..size].copy_from_slice(&bytes);
        self.position += size as u64;
        Ok(size)
    }
}

impl Seek for DocumentReader {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let position = match position {
            SeekFrom::Start(position) => i128::from(position),
            SeekFrom::End(offset) => i128::from(self.lease.length) + i128::from(offset),
            SeekFrom::Current(offset) => i128::from(self.position) + i128::from(offset),
        };
        self.position = u64::try_from(position).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid document seek")
        })?;
        Ok(self.position)
    }
}

#[derive(Deserialize)]
struct OpenedDocument {
    handle: u64,
    length: u64,
}

pub(crate) struct DocumentLease {
    host: Arc<dyn DocumentHost>,
    handle: u64,
    pub length: u64,
}

impl DocumentLease {
    fn open(uri: &str) -> SourceResult<Self> {
        let opened: OpenedDocument = request(serde_json::json!({"op":"open", "uri":uri}))?;
        Ok(Self {
            host: Arc::clone(host()?),
            handle: opened.handle,
            length: opened.length,
        })
    }

    pub fn read(&self, offset: u64, length: u32) -> SourceResult<Vec<u8>> {
        self.host.read(self.handle, offset, length)
    }
}

impl Drop for DocumentLease {
    fn drop(&mut self) {
        self.host.close(self.handle);
    }
}

pub(crate) struct DocumentAccess {
    pub root: DocumentRoot,
    opened: Mutex<HashMap<String, Weak<DocumentLease>>>,
}

impl DocumentAccess {
    pub fn new(root: DocumentRoot) -> Self {
        Self {
            root,
            opened: Mutex::new(HashMap::new()),
        }
    }

    /// A fragment is our locator metadata, never part of a provider URI.
    pub fn resolve(&self, relative: &str) -> SourceResult<DocumentEntry> {
        self.resolve_path(relative).map(|(_, entry)| entry)
    }

    pub fn resolve_path(&self, relative: &str) -> SourceResult<(String, DocumentEntry)> {
        if let Some(uri) = relative_parts(relative).1 {
            let (_, uri) = library::document_fragment_parts(uri).ok_or(SourceError::NotFound)?;
            return Ok((relative_parts(relative).0.to_owned(), stat_document(&uri)?));
        }
        let mut entry = stat_document(&self.root.uri)?;
        let mut path = Vec::new();
        for name in relative.split('/').filter(|name| !name.is_empty()) {
            if let Some((_, uri)) = name.rsplit_once('\u{1f}') {
                let uri = percent_encoding::percent_decode_str(uri)
                    .decode_utf8()
                    .map_err(|_| SourceError::NotFound)?;
                entry = stat_document(&uri)?;
            } else {
                entry = find_document_child(&entry.uri, name)?.ok_or(SourceError::NotFound)?;
            }
            path.push(if entry.directory {
                format!(
                    "{}\u{1f}{}",
                    entry.name,
                    percent_encoding::utf8_percent_encode(
                        &entry.uri,
                        percent_encoding::NON_ALPHANUMERIC
                    )
                )
            } else {
                entry.name.clone()
            });
        }
        Ok((path.join("/"), entry))
    }

    pub fn open(&self, relative: &str) -> SourceResult<Arc<DocumentLease>> {
        let uri = if let Some(uri) = relative_parts(relative).1 {
            library::document_fragment_parts(uri)
                .ok_or(SourceError::NotFound)?
                .1
        } else if relative.is_empty() {
            self.root.uri.clone()
        } else {
            self.resolve(relative)?.uri
        };
        {
            let mut opened = self.opened.lock().unwrap_or_else(|p| p.into_inner());
            opened.retain(|_, lease| lease.strong_count() > 0);
            if let Some(lease) = opened.get(&uri).and_then(Weak::upgrade) {
                return Ok(lease);
            }
        }
        let lease = Arc::new(DocumentLease::open(&uri)?);
        let mut opened = self.opened.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(lease) = opened.get(&uri).and_then(Weak::upgrade) {
            return Ok(lease);
        }
        opened.insert(uri, Arc::downgrade(&lease));
        Ok(lease)
    }

    pub fn save(
        &self,
        relative: &str,
        source: &Path,
        revision: Option<&str>,
        existed: bool,
    ) -> SourceResult<()> {
        if existed {
            let entry = self.resolve(relative)?;
            return save_document(&entry.uri, source, revision);
        }
        let (parent, name) = relative.rsplit_once('/').unwrap_or(("", relative));
        let parent = self.resolve(parent)?;
        create_document(&parent.uri, name, "application/octet-stream", source)?;
        Ok(())
    }

    pub fn remove(&self, relative: &str) -> SourceResult<()> {
        delete_document(&self.resolve(relative)?.uri)
    }

    pub fn rename(&self, from: &str, to: &str) -> SourceResult<()> {
        let entry = self.resolve(from)?;
        let (parent, name) = to.rsplit_once('/').unwrap_or(("", to));
        let parent = self.resolve(parent)?;
        request::<serde_json::Value>(
            serde_json::json!({"op":"move", "uri":entry.uri, "parent":parent.uri, "name":name}),
        )?;
        Ok(())
    }
}

pub(crate) fn document_relative(path: &str, native_id: &str, uri: &str) -> String {
    format!(
        "{path}#{}",
        library::document_locator_fragment(native_id, uri)
    )
}

pub(crate) fn relative_parts(path: &str) -> (&str, Option<&str>) {
    path.rsplit_once('#')
        .filter(|(_, fragment)| library::document_fragment_parts(fragment).is_some())
        .map_or((path, None), |(path, uri)| (path, Some(uri)))
}

pub(crate) fn display_path(path: &str) -> String {
    relative_parts(path)
        .0
        .split('/')
        .map(|part| part.split('\u{1f}').next().unwrap_or(part))
        .collect::<Vec<_>>()
        .join("/")
}
