use std::fs;
use std::path::{self, MAIN_SEPARATOR, Path};

use crate::Result;
use crate::process::{repo_root, run_command, temp_path, write_string};

const INSTALLER_USAGE: &str = "Usage: cargo run --locked -p xtask -- generate windows-installer STAGE_DIR LOCALE_DIR MAKENSIS OUTPUT_DIR VERSION PROJECT_NAME DISPLAY_NAME APP_ID COMMAND_NAME";
const UNINSTALLER_USAGE: &str = "Usage: cargo run --locked -p xtask -- generate windows-uninstaller STAGE_DIR LOCALE_DIR MAKENSIS VERSION PROJECT_NAME DISPLAY_NAME APP_ID COMMAND_NAME";
const UNINSTALLER: &str = "Uninstall.exe";

struct Installer<'a> {
    stage: &'a Path,
    locale_dir: &'a Path,
    compiler: &'a str,
    version: &'a str,
    project_name: &'a str,
    display_name: &'a str,
    app_id: &'a str,
    command_name: &'a str,
}

/// Packs the stage, which holds the Uninstall.exe of `windows-uninstaller`, into OUTPUT_DIR.
pub(crate) fn installer_command(args: Vec<String>) -> Result<()> {
    let [stage, locale_dir, compiler, output_dir, identity @ ..] = args.as_slice() else {
        return Err(INSTALLER_USAGE.into());
    };
    Installer::new(stage, locale_dir, compiler, identity, INSTALLER_USAGE)?
        .run(Some(Path::new(output_dir)))
}

/// Writes the stage's Uninstall.exe, so it can be signed before the installer packs it.
pub(crate) fn uninstaller_command(args: Vec<String>) -> Result<()> {
    let [stage, locale_dir, compiler, identity @ ..] = args.as_slice() else {
        return Err(UNINSTALLER_USAGE.into());
    };
    Installer::new(stage, locale_dir, compiler, identity, UNINSTALLER_USAGE)?.run(None)
}

/// Prefixes a makensis option the way the host's makensis parses it.
pub(crate) fn makensis_option(name: &str) -> String {
    let prefix = if cfg!(windows) { '/' } else { '-' };
    format!("{prefix}{name}")
}

impl<'a> Installer<'a> {
    fn new(
        stage: &'a str,
        locale_dir: &'a str,
        compiler: &'a str,
        identity: &'a [String],
        usage: &str,
    ) -> Result<Self> {
        let [version, project_name, display_name, app_id, command_name] = identity else {
            return Err(usage.into());
        };
        Ok(Self {
            stage: Path::new(stage),
            locale_dir: Path::new(locale_dir),
            compiler,
            version,
            project_name,
            display_name,
            app_id,
            command_name,
        })
    }

    /// Builds the installer into `output`, or without one only the stage's Uninstall.exe.
    fn run(&self, output: Option<&Path>) -> Result<()> {
        let work = temp_path("windows-installer");
        fs::create_dir_all(&work)?;
        let built = self.build(&work, output);
        let removed = fs::remove_dir_all(&work);
        built?;
        Ok(removed?)
    }

    fn build(&self, work: &Path, output: Option<&Path>) -> Result<()> {
        let root = repo_root()?;
        let languages = work.join("languages.nsh");
        let inventory = work.join("install-files.txt");
        write_string(
            &languages,
            &crate::windows_i18n::languages(self.locale_dir, self.compiler)?,
        )?;
        write_inventory(self.stage, &inventory)?;
        let stage = native(self.stage)?;
        let uninstaller = self.stage.join(UNINSTALLER);
        let pass = match output {
            Some(output) => {
                if !uninstaller.is_file() {
                    return Err(format!(
                        "{} is missing; generate windows-uninstaller writes it",
                        uninstaller.display()
                    )
                    .into());
                }
                fs::create_dir_all(output)?;
                vec![
                    ("RUFIN_STAGE_FILES", format!("{stage}{MAIN_SEPARATOR}*")),
                    ("RUFIN_OUTPUT_DIR", native(output)?),
                ]
            }
            // The uninstaller is all this pass keeps, so its installer packs only the license.
            None => vec![
                ("RUFIN_STAGE_FILES", native(&self.stage.join("LICENSE"))?),
                ("RUFIN_OUTPUT_DIR", native(work)?),
                ("RUFIN_UNINSTALLER", native(&uninstaller)?),
            ],
        };
        let defines = pass.into_iter().chain([
            ("RUFIN_STAGE_DIR", stage),
            (
                "RUFIN_ASSET_DIR",
                native(&root.join("packaging/windows/assets"))?,
            ),
            ("RUFIN_LANGUAGES_FILE", native(&languages)?),
            ("RUFIN_FILES_FILE", native(&inventory)?),
            ("RUFIN_APP_ID", self.app_id.to_owned()),
            ("RUFIN_COMMAND_NAME", self.command_name.to_owned()),
            ("RUFIN_DISPLAY_NAME", self.display_name.to_owned()),
            ("RUFIN_PROJECT_NAME", self.project_name.to_owned()),
            ("RUFIN_VERSION", self.version.to_owned()),
            ("RUFIN_VERSION_QUAD", version_quad(self.version)?),
        ]);
        // Warnings are errors: an unknown define stays literal text in the installer.
        let mut args = vec![makensis_option("WX")];
        args.extend(defines.map(|(name, value)| makensis_option(&format!("D{name}={value}"))));
        args.push(native(&root.join("packaging/windows/rufin.nsi"))?);
        run_command(self.compiler, args)
    }
}

/// makensis splits paths only at backslashes on Windows, so it gets native absolute paths.
fn native(path: &Path) -> Result<String> {
    let path = path::absolute(path)?;
    let path = path
        .to_str()
        .ok_or_else(|| format!("{} is not valid Unicode", path.display()))?;
    Ok(if cfg!(windows) {
        path.replace('/', "\\")
    } else {
        path.to_owned()
    })
}

/// Windows file versions take four numbers: MAJOR.MINOR.PATCH.0.
fn version_quad(version: &str) -> Result<String> {
    let invalid = || format!("{version} does not start with MAJOR.MINOR.PATCH");
    let mut parts = version.splitn(3, '.');
    let (Some(major), Some(minor), Some(rest)) = (parts.next(), parts.next(), parts.next()) else {
        return Err(invalid().into());
    };
    let patch = &rest[..rest.bytes().take_while(u8::is_ascii_digit).count()];
    if [major, minor, patch]
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(invalid().into());
    }
    // A Nightly version counts the commits since the release as a fourth number.
    let build = rest[patch.len()..]
        .strip_prefix('.')
        .map(|build| &build[..build.bytes().take_while(u8::is_ascii_digit).count()])
        .filter(|build| !build.is_empty())
        .unwrap_or("0");
    Ok(format!("{major}.{minor}.{patch}.{build}"))
}

fn write_inventory(root: &Path, output: &Path) -> Result<()> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    let mut directories = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            let relative =
                crate::process::path_to_slash(path.strip_prefix(root)?).replace('/', "\\");
            if relative == UNINSTALLER {
                // The installer backs up and deletes Uninstall.exe by name, as one it wrote itself.
                continue;
            }
            if entry.file_type()?.is_dir() {
                directories.push(relative);
                pending.push(path);
            } else {
                files.push(relative);
            }
        }
    }
    files.sort();
    directories.sort();
    // Delete files first, then attempt child directories before their parents.
    // UTF-16LE matches NSIS FileReadUTF16LE, including non-ASCII filenames.
    let inventory = files
        .into_iter()
        .map(|path| format!("F{path}\r\n"))
        .chain(
            directories
                .into_iter()
                .rev()
                .map(|path| format!("D{path}\r\n")),
        )
        .collect::<String>();
    fs::write(
        output,
        inventory
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )?;
    Ok(())
}
