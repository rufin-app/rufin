use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lindera::dictionary::load_fs_dictionary;
use sha2::{Digest, Sha256};

#[cfg(feature = "bindings")]
uniffi::custom_type!(PathBuf, String, {
    remote,
    lower: |path| path.to_string_lossy().into_owned(),
    try_lift: |path| Ok(PathBuf::from(path)),
});

// The IPADIC that lindera's own release publishes, for the lindera in Cargo.lock: lindera reads
// only its own major version's dictionary format. `cargo run --locked -p japanese-dictionary`
// writes both values after checking that lindera reads the archive.
const LINDERA_VERSION: &str = "7.4.0";
const DICTIONARY_SHA256: &str = "d8be5914eec88b9eb887a23f4084bb5f64c925ce809f828c9f1ecb2bf4a7aa1c";

#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(feature = "bindings", derive(uniffi::Enum))]
pub enum JapaneseDictionaryStatus {
    #[default]
    Idle,
    Loading,
    Downloading,
    Ready(PathBuf),
    Failed,
    /// Not installed, and private mode keeps it from downloading.
    Private,
}

pub fn prepare_dictionary(directory: &Path, downloading: impl FnOnce()) -> Result<PathBuf, String> {
    let url = format!(
        "https://github.com/lindera/lindera/releases/download/v{LINDERA_VERSION}/lindera-ipadic-{LINDERA_VERSION}.zip"
    );
    install_dictionary(directory, &url, DICTIONARY_SHA256, downloading)
        .map_err(|error| error.to_string())
}

pub fn japanese_dictionary_path(directory: &Path) -> PathBuf {
    directory.join(format!("ipadic-{LINDERA_VERSION}"))
}

fn install_dictionary(
    directory: &Path,
    url: &str,
    sha256: &str,
    downloading: impl FnOnce(),
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let destination = japanese_dictionary_path(directory);
    if destination.is_dir() {
        load_fs_dictionary(&destination)?;
        return Ok(destination);
    }

    fs::create_dir_all(directory)?;
    // Keep incomplete downloads out of the installed directory, on the same filesystem
    // so publication is a rename. Dropping the temporary directory cleans up failures.
    let staging = tempfile::tempdir_in(directory)?;
    let mut archive = tempfile::tempfile_in(staging.path())?;
    downloading();
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .build()?
        .get(url)
        .send()?
        .error_for_status()?
        .copy_to(&mut archive)?;
    archive.seek(SeekFrom::Start(0))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = archive.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    if hex(&hasher.finalize()) != sha256 {
        return Err("the downloaded dictionary does not match its SHA-256".into());
    }
    zip::ZipArchive::new(archive)?.extract(staging.path())?;
    let extracted = staging.path().join("lindera-ipadic");
    // Validate and close the memory mappings before moving files (also on Windows).
    load_fs_dictionary(&extracted)?;
    fs::rename(extracted, &destination)?;
    // A dictionary an earlier release installed is not read again.
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path != destination && path != staging.path() {
            fs::remove_dir_all(&path)?;
        }
    }
    Ok(destination)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_download_does_not_install_partial_dictionary() {
        let directory = tempfile::tempdir().unwrap();
        assert!(
            install_dictionary(
                directory.path(),
                "http://127.0.0.1:0/unavailable",
                "",
                || {}
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }
}
