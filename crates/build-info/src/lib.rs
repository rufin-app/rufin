//! What the build was made from. Only Rufin's executables depend on this, so a new commit
//! links them again and compiles nothing else.

/// `git describe --long --dirty` of the source: the last release, the commits since, the
/// commit's short hash and whether files had changes no commit holds. Empty when the build was
/// neither made from a repository nor told its commit.
pub const DESCRIBE: &str = env!("RUFIN_BUILD_DESCRIBE");

/// How the build is packaged, as its recipe names it; empty for a build from source.
pub const PACKAGE: &str = env!("RUFIN_BUILD_PACKAGE");
