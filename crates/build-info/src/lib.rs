//! What the build was made from. Only Rufin's executables depend on this, so a new commit
//! links them again and compiles nothing else.

/// The app's version: the release in Cargo.toml, or the one a Nightly build was told, which
/// counts the commits since that release as a fourth number.
pub const VERSION: &str = env!("RUFIN_BUILD_VERSION");

/// `git describe --long --dirty` of the source: the last release, the commits since, the
/// commit's short hash and whether files had changes no commit holds. Empty when the build was
/// neither made from a repository nor told its commit.
pub const DESCRIBE: &str = env!("RUFIN_BUILD_DESCRIBE");

/// How the build is packaged, as its recipe names it; empty for a build from source.
pub const PACKAGE: &str = env!("RUFIN_BUILD_PACKAGE");
