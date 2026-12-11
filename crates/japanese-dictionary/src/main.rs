//! The Japanese dictionary Rufin downloads is lindera's own IPADIC release for the lindera in
//! Cargo.lock. This keeps its version and SHA-256 in `crates/lyrics/src/dictionary.rs` in step,
//! after checking that this lindera reads the archive as the app installs it. It runs after
//! dependency updates (`just generate`, Renovate) and downloads only when lindera changed.

use std::error::Error;
use std::fs;
use std::path::Path;
use std::process::Command;

use lindera::dictionary::load_fs_dictionary;
use lindera::mode::Mode;
use lindera::segmenter::Segmenter;
use sha2::{Digest, Sha256};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const SOURCE: &str = "crates/lyrics/src/dictionary.rs";

fn main() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let locked = locked_version(&fs::read_to_string(root.join("Cargo.lock"))?)?;
    let path = root.join(SOURCE);
    let source = fs::read_to_string(&path)?;
    let pinned = constant(&source, "LINDERA_VERSION")?;
    if pinned == locked {
        return Ok(());
    }
    let sha256 = checked_archive(&locked)?;
    let source = source
        .replacen(
            &format!("const LINDERA_VERSION: &str = \"{pinned}\";"),
            &format!("const LINDERA_VERSION: &str = \"{locked}\";"),
            1,
        )
        .replacen(
            &format!(
                "const DICTIONARY_SHA256: &str = \"{}\";",
                constant(&source, "DICTIONARY_SHA256")?
            ),
            &format!("const DICTIONARY_SHA256: &str = \"{sha256}\";"),
            1,
        );
    fs::write(&path, source)?;
    Ok(())
}

fn locked_version(lock: &str) -> Result<String> {
    let mut lines = lock.lines();
    while let Some(line) = lines.next() {
        if line == "name = \"lindera\"" {
            return lines
                .next()
                .and_then(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
                .map(ToOwned::to_owned)
                .ok_or_else(|| "Cargo.lock has lindera without a version".into());
        }
    }
    Err("Cargo.lock has no lindera".into())
}

fn constant(source: &str, name: &str) -> Result<String> {
    let prefix = format!("const {name}: &str = \"");
    source
        .lines()
        .find_map(|line| line.strip_prefix(&prefix)?.strip_suffix("\";"))
        .map(ToOwned::to_owned)
        .ok_or_else(|| format!("{SOURCE} has no {name}").into())
}

/// Downloads the release's IPADIC, checks that lindera reads it from the folder the app unpacks,
/// and returns its SHA-256.
fn checked_archive(version: &str) -> Result<String> {
    let temporary = tempfile::tempdir()?;
    let archive = temporary.path().join("ipadic.zip");
    let status = Command::new("curl")
        .args(["--fail", "--location", "--silent", "--show-error"])
        .args(["--retry", "5", "--retry-all-errors"])
        .arg(format!(
            "https://github.com/lindera/lindera/releases/download/v{version}/lindera-ipadic-{version}.zip"
        ))
        .arg("--output")
        .arg(&archive)
        .status()?;
    if !status.success() {
        return Err(format!("lindera {version} publishes no IPADIC archive").into());
    }
    let sha256 = Sha256::digest(fs::read(&archive)?)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    zip::ZipArchive::new(fs::File::open(&archive)?)?.extract(temporary.path())?;
    let segmenter = Segmenter::new(
        Mode::Normal,
        load_fs_dictionary(&temporary.path().join("lindera-ipadic"))?,
        None,
    );
    let mut tokens = segmenter.segment("夜空に光る星".into())?;
    let reading: String = tokens
        .iter_mut()
        .map(|token| {
            token
                .details()
                .get(7)
                .copied()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    if reading != "ヨゾラニヒカルホシ" {
        return Err(format!("lindera {version} reads 夜空に光る星 as {reading}").into());
    }
    Ok(sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Renovate merges a lindera bump even when this tool failed on it.
    #[test]
    fn pin_follows_locked_lindera() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let locked = locked_version(&fs::read_to_string(root.join("Cargo.lock")).unwrap());
        let source = fs::read_to_string(root.join(SOURCE)).unwrap();
        assert_eq!(
            constant(&source, "LINDERA_VERSION").unwrap(),
            locked.unwrap(),
            "run `cargo run --locked -p japanese-dictionary`"
        );
    }
}
