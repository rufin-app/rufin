use std::path::PathBuf;

/// Where the Rufin running on this profile listens for commands: a socket file, or on Windows
/// a named pipe. The name carries the profile, so a Rufin started on other folders, or by
/// another user of the machine, has its own.
pub fn endpoint() -> Option<PathBuf> {
    let folders = app_identity::folders()?;
    let name = format!(
        "{}-{:016x}",
        app_identity::PROJECT_NAME.to_lowercase(),
        fnv1a(folders.config.as_os_str().as_encoded_bytes())
    );
    #[cfg(windows)]
    {
        Some(PathBuf::from(format!(r"\\.\pipe\{name}")))
    }
    #[cfg(not(windows))]
    {
        let directory = std::env::var_os("XDG_RUNTIME_DIR")
            .filter(|directory| !directory.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                // macOS has no runtime folder; its temporary folder is the user's own.
                if cfg!(target_os = "macos") {
                    std::env::temp_dir()
                } else {
                    folders
                        .state
                        .clone()
                        .unwrap_or_else(|| folders.cache.clone())
                }
            });
        Some(directory.join(format!("{name}.sock")))
    }
}

/// The client and the app are separate programs on Windows, so the hash is one both compute
/// alike whatever compiler built them.
fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}
