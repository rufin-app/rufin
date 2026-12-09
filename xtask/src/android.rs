use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Result;
use crate::process::{command_stdout, read_to_string, repo_root, write_string};

const GSTREAMER_VERSION: &str = "1.28.9";
const GSTREAMER_SHA256: &str = "04ca3f41c8fc7359c4f92f3705ffee0533890b1f5ea94a49509f1ede0d241a53";
// Every download unpacks all ABIs, so a cached SDK serves arm64 checks and releases alike.
const GSTREAMER_ARCHITECTURES: [&str; 3] = ["arm64", "armv7", "x86_64"];
// An APK's versionCode is the release's version-code * 10 + its position here, so devices that
// run both ARM ABIs get arm64. F-Droid's recipe repeats these offsets in VercodeOperation.
const ABIS: [&str; 3] = ["armeabi-v7a", "arm64-v8a", "x86_64"];
const FASTLANE: &str = "android/app/fastlane/metadata/android/en-US";
const METAINFO: &str = "resources/app.rufin.rufin.metainfo.xml";
// F-Droid cuts changelogs at 500 characters.
const CHANGELOG_LIMIT: usize = 500;

pub(crate) fn run(args: Vec<String>) -> Result<()> {
    let root = repo_root()?;
    env::set_current_dir(&root)?;
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["metadata"] => metadata(),
        ["build", distribution @ ("stable" | "development" | "nightly")] => {
            let _lock = lock_checkout(&root)?;
            build(&root, distribution, None)
        }
        ["build", distribution @ ("stable" | "development" | "nightly"), abi] => {
            let _lock = lock_checkout(&root)?;
            build(&root, distribution, Some(abi))
        }
        ["native", variant, distribution @ ("stable" | "development" | "nightly"), abis] => {
            native(&root, variant, distribution, abis)
        }
        ["install"] => {
            let _lock = lock_checkout(&root)?;
            install(&root, false)
        }
        ["install", "emulator"] => {
            let _lock = lock_checkout(&root)?;
            install(&root, true)
        }
        ["clippy"] => clippy(&root),
        _ => Err("Usage: xtask android build stable|development|nightly [ABI]\n       xtask android install [emulator]\n       xtask android clippy\n       xtask android native VARIANT stable|development|nightly ABIS".into()),
    }
}

fn metadata() -> Result<()> {
    let cargo: serde_json::Value = serde_json::from_str(&command_stdout(
        "cargo",
        ["metadata", "--locked", "--no-deps", "--format-version", "1"],
    )?)?;
    let (version, version_codes) = match nightly_version()? {
        Some((version, version_code)) => (
            version,
            // F-Droid, which needs a code per ABI, does not carry Nightly builds.
            ABIS.iter()
                .map(|abi| ((*abi).to_owned(), version_code.into()))
                .collect(),
        ),
        None => {
            let (version, version_code) = workspace_version()?;
            (version, version_codes(version_code))
        }
    };
    println!(
        "{}",
        serde_json::json!({
            "version": version,
            "versionCodes": version_codes,
            "gstreamerVersion": GSTREAMER_VERSION,
            "stableId": app_identity::STABLE_APP_ID,
            "stableName": app_identity::STABLE_DISPLAY_NAME,
            "developmentId": app_identity::DEVELOPMENT_APP_ID,
            "developmentName": app_identity::DEVELOPMENT_DISPLAY_NAME,
            "nightlyId": app_identity::NIGHTLY_APP_ID,
            "nightlyName": app_identity::NIGHTLY_DISPLAY_NAME,
            "cargoTarget": cargo["target_directory"],
            "abis": ABIS.join(","),
        })
    );
    Ok(())
}

// The version a Nightly build is told in `RUFIN_VERSION`, as the Rust build reads it, and its
// versionCode: each of the four numbers in its own digits, so a later build has a higher one.
fn nightly_version() -> Result<Option<(String, u32)>> {
    let Some(version) = env::var("RUFIN_VERSION")
        .ok()
        .map(|version| version.trim().to_owned())
        .filter(|version| !version.is_empty())
    else {
        return Ok(None);
    };
    let numbers = version
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>();
    match numbers.as_deref() {
        Ok(
            [
                major @ 0..=20,
                minor @ 0..=99,
                patch @ 0..=99,
                ahead @ 0..=9_999,
            ],
        ) => {
            let code = major * 100_000_000 + minor * 1_000_000 + patch * 10_000 + ahead;
            Ok(Some((version, code)))
        }
        _ => Err(format!("RUFIN_VERSION {version} has no Android versionCode").into()),
    }
}

// Read at run time: `release prepare` runs this after rewriting the versions.
fn workspace_version() -> Result<(String, u32)> {
    let manifest = read_to_string(Path::new("Cargo.toml"))?;
    let mut section = "";
    let (mut version, mut code) = (None, None);
    for line in manifest.lines() {
        if line.starts_with('[') {
            section = line;
        } else if section == "[workspace.package]" {
            version = version.or(line.strip_prefix("version = ").map(|v| v.trim_matches('"')));
        } else if section == "[workspace.metadata.android]" {
            code = code.or(line.strip_prefix("version-code = "));
        }
    }
    match (version, code.map(str::parse)) {
        (Some(version), Some(Ok(code))) => Ok((version.to_owned(), code)),
        _ => Err("Cargo.toml is missing the workspace version or Android version-code".into()),
    }
}

fn version_codes(version_code: u32) -> serde_json::Map<String, serde_json::Value> {
    (1..)
        .zip(ABIS)
        .map(|(offset, abi)| (abi.to_owned(), (version_code * 10 + offset).into()))
        .collect()
}

// Writes F-Droid's store listing from the MetaInfo that Flathub shows, and the release's
// changelog under every APK's versionCode.
pub(crate) fn fastlane() -> Result<()> {
    let root = repo_root()?;
    let (version, version_code) = workspace_version()?;
    let metainfo = read_to_string(&root.join(METAINFO))?;
    let document = roxmltree::Document::parse(&metainfo)?;
    let component = document.root_element();
    fn child<'a, 'input>(
        parent: roxmltree::Node<'a, 'input>,
        name: &str,
    ) -> Result<roxmltree::Node<'a, 'input>> {
        parent
            .children()
            .find(|node| node.has_tag_name(name))
            .ok_or_else(|| format!("MetaInfo is missing <{name}>").into())
    }
    let text = |node: roxmltree::Node<'_, '_>| {
        node.descendants()
            .filter(|node| node.is_text())
            .filter_map(|node| node.text())
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let escape = |text: String| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut description = String::new();
    for block in child(component, "description")?
        .children()
        .filter(|node| node.is_element())
    {
        match block.tag_name().name() {
            "p" => description.push_str(&format!("<p>{}</p>\n", escape(text(block)))),
            "ul" | "ol" => {
                let list = block.tag_name().name();
                description.push_str(&format!("<{list}>\n"));
                for item in block.children().filter(|node| node.has_tag_name("li")) {
                    description.push_str(&format!("<li>{}</li>\n", escape(text(item))));
                }
                description.push_str(&format!("</{list}>\n"));
            }
            name => return Err(format!("MetaInfo description has unexpected <{name}>").into()),
        }
    }
    let release = child(component, "releases")?
        .children()
        .find(|node| node.has_tag_name("release") && node.attribute("version") == Some(&version))
        .ok_or_else(|| format!("MetaInfo has no release {version}"))?;
    let summary = text(child(child(release, "description")?, "p")?);
    let link = format!("\n\nhttps://github.com/rufin-app/rufin/releases/tag/v{version}\n");
    let room = CHANGELOG_LIMIT - link.chars().count();
    let changelog = if summary.chars().count() <= room {
        summary + &link
    } else {
        let cut: String = summary.chars().take(room - 1).collect();
        let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(head, _)| head);
        format!("{cut}…{link}")
    };

    let fastlane = root.join(FASTLANE);
    fs::create_dir_all(fastlane.join("changelogs"))?;
    fs::create_dir_all(fastlane.join("images"))?;
    write_string(
        &fastlane.join("title.txt"),
        &format!("{}\n", text(child(component, "name")?)),
    )?;
    write_string(
        &fastlane.join("short_description.txt"),
        &format!("{}\n", text(child(component, "summary")?)),
    )?;
    write_string(&fastlane.join("full_description.txt"), &description)?;
    for code in version_codes(version_code).values() {
        write_string(&fastlane.join(format!("changelogs/{code}.txt")), &changelog)?;
    }
    copy_file(
        &root.join("resources/icons/hicolor/512x512/apps/app.rufin.rufin.png"),
        &fastlane.join("images/icon.png"),
    )
}

/// Builds of one checkout share CMake, Gradle and artifact paths, so they run one at a time; an
/// install keeps the lock until `adb` has read the APK.
fn lock_checkout(root: &Path) -> Result<fs::File> {
    let path = root.join("android/build/xtask.lock");
    fs::create_dir_all(path.parent().unwrap())?;
    let file = fs::File::create(path)?;
    if file.try_lock().is_err() {
        println!("Waiting for another Android build in this checkout");
        file.lock()?;
    }
    Ok(file)
}

fn execute(command: &mut Command) -> Result<()> {
    let status = command.status()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "{} failed with {status}",
            command.get_program().to_string_lossy()
        )
        .into())
    }
}

fn build(root: &Path, distribution: &str, abi: Option<&str>) -> Result<()> {
    let android = root.join("android");
    let (variant, build_type, prefix) = match distribution {
        "development" => ("DevelopmentDebug", "debug", "Rufin.Devel"),
        "nightly" => ("NightlyRelease", "release", "Rufin.Nightly-android"),
        _ => ("StableRelease", "release", "Rufin-android"),
    };
    let output = android.join(format!("app/build/outputs/apk/{distribution}/{build_type}"));
    // Incremental APK replacement can leave old native libraries as unused space.
    // Rebuild the archives while keeping the native compilation caches.
    if output.exists() {
        for entry in fs::read_dir(&output)? {
            let path = entry?.path();
            if path.extension() == Some(OsStr::new("apk")) {
                fs::remove_file(path)?;
            }
        }
    }
    let mut gradle = Command::new(android.join("gradlew"));
    gradle
        .arg("-p")
        .arg(&android)
        .arg(format!("assemble{variant}"));
    if let Some(abi) = abi {
        gradle.arg(format!("-PandroidAbis={abi}"));
    }
    execute(&mut gradle)?;
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(output.join("output-metadata.json"))?)?;
    // Obtainium installs the APK whose name carries the device ABI.
    for element in metadata["elements"]
        .as_array()
        .ok_or("Gradle did not produce an APK")?
    {
        let (Some(filename), Some(abi)) = (
            element["outputFile"].as_str(),
            element["filters"][0]["value"].as_str(),
        ) else {
            return Err("Gradle produced an APK without an ABI".into());
        };
        let destination = root
            .join(".local/artifacts")
            .join(format!("{prefix}-{abi}.apk"));
        copy_file(&output.join(filename), &destination)?;
        fs::File::options()
            .write(true)
            .open(&destination)?
            .set_modified(std::time::SystemTime::now())?;
        println!("Created {}", destination.display());
    }
    Ok(())
}

fn download_gstreamer(destination: &Path) -> Result<()> {
    println!("Downloading GStreamer {GSTREAMER_VERSION} Android SDK…");
    fs::create_dir_all(destination)?;
    let temporary = tempfile::tempdir_in(destination)?;
    let archive = temporary.path().join("gstreamer.tar.xz");
    execute(
        Command::new("curl")
            // The 1 GB archive comes from a slow server that drops connections; resume on retry.
            .args(["--fail", "--location", "--progress-bar", "--continue-at", "-"])
            .args(["--retry", "20", "--retry-delay", "5", "--retry-all-errors"])
            .arg(format!(
                "https://gstreamer.freedesktop.org/data/pkg/android/{GSTREAMER_VERSION}/gstreamer-1.0-android-universal-{GSTREAMER_VERSION}.tar.xz"
            ))
            .arg("--output")
            .arg(&archive),
    )?;
    let checksum = if env::consts::OS == "macos" {
        command_stdout(
            "shasum",
            [OsStr::new("-a"), OsStr::new("256"), archive.as_os_str()],
        )?
    } else {
        command_stdout("sha256sum", [&archive])?
    };
    if checksum.split_whitespace().next() != Some(GSTREAMER_SHA256) {
        return Err("GStreamer Android SDK checksum does not match the pinned release".into());
    }
    execute(
        Command::new("tar")
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(temporary.path())
            .args(GSTREAMER_ARCHITECTURES),
    )?;
    for arch in GSTREAMER_ARCHITECTURES {
        let target = destination.join(arch);
        if target.exists() {
            fs::remove_dir_all(&target)?;
        }
        fs::rename(temporary.path().join(arch), target)?;
    }
    Ok(())
}

struct Toolchain {
    android: PathBuf,
    ndk: PathBuf,
    compiler_dir: PathBuf,
    gst: PathBuf,
}

struct Target<'a> {
    abi: &'a str,
    rust: &'static str,
    sdk_arch: &'static str,
    compiler: &'static str,
}

fn toolchain<'a>(root: &Path, abis: &'a str) -> Result<(Toolchain, Vec<Target<'a>>)> {
    let android = root.join("android");
    let mut sdk = env::var_os("ANDROID_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            directories::BaseDirs::new()
                .expect("home directory")
                .home_dir()
                .join("Android/Sdk")
        });
    let mut custom_gst = env::var_os("GSTREAMER_ROOT_ANDROID").map(PathBuf::from);
    let properties = android.join("local.properties");
    if properties.exists() {
        for line in fs::read_to_string(properties)?.lines() {
            if let Some(path) = line.strip_prefix("sdk.dir=") {
                sdk = path.into();
            }
            if let Some(path) = line.strip_prefix("gstreamer.dir=") {
                custom_gst = Some(path.into());
            }
        }
    }
    let host = match env::consts::OS {
        "linux" => "linux-x86_64",
        "macos" => "darwin-x86_64",
        _ => return Err("Android native builds currently require Linux or macOS.".into()),
    };
    // Worktrees share the main checkout's SDK; each would otherwise download its own 1 GB copy.
    let common = command_stdout(
        "git",
        [
            OsStr::new("-C"),
            root.as_os_str(),
            OsStr::new("rev-parse"),
            OsStr::new("--path-format=absolute"),
            OsStr::new("--git-common-dir"),
        ],
    )?;
    let checkout = Path::new(common.trim()).parent().unwrap_or(root);
    let gst = custom_gst.clone().unwrap_or_else(|| {
        checkout.join(format!("android/.toolchains/gstreamer-{GSTREAMER_VERSION}"))
    });
    let targets = abis
        .split(',')
        .map(|abi| {
            let (rust, sdk_arch, compiler) = match abi {
                "arm64-v8a" => ("aarch64-linux-android", "arm64", "aarch64-linux-android"),
                "armeabi-v7a" => (
                    "armv7-linux-androideabi",
                    "armv7",
                    "armv7a-linux-androideabi",
                ),
                "x86_64" => ("x86_64-linux-android", "x86_64", "x86_64-linux-android"),
                _ => return Err(format!("Unknown Android ABI: {abi}")),
            };
            Ok(Target {
                abi,
                rust,
                sdk_arch,
                compiler,
            })
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut missing = targets
        .iter()
        .map(|target| target.sdk_arch)
        .filter(|arch| {
            !gst.join(arch)
                .join("lib/pkgconfig/gstreamer-1.0.pc")
                .is_file()
        })
        .collect::<Vec<_>>();
    missing.sort_unstable();
    missing.dedup();
    if !missing.is_empty() {
        if custom_gst.is_some() {
            return Err(format!(
                "GStreamer SDK at {} is missing architectures: {}",
                gst.display(),
                missing.join(", ")
            )
            .into());
        }
        download_gstreamer(&gst)?;
    }
    let ndk = sdk.join("ndk/29.0.14206865");
    let compiler_dir = ndk.join("toolchains/llvm/prebuilt").join(host).join("bin");
    Ok((
        Toolchain {
            android,
            ndk,
            compiler_dir,
            gst,
        },
        targets,
    ))
}

impl Toolchain {
    fn cargo(&self, target: &Target, subcommand: &str) -> Command {
        let suffix = target.rust.replace('-', "_");
        let compiler = self
            .compiler_dir
            .join(format!("{}24-clang", target.compiler));
        let mut cargo = Command::new("cargo");
        cargo
            .args([
                subcommand,
                "--locked",
                "--target",
                target.rust,
                "--jobs",
                "4",
            ])
            .env("CARGO_TARGET_DIR", self.android.join("build/rust"))
            .env(
                format!("CARGO_TARGET_{}_LINKER", suffix.to_uppercase()),
                &compiler,
            )
            .env(format!("CC_{suffix}"), &compiler)
            .env(
                format!("CXX_{suffix}"),
                self.compiler_dir
                    .join(format!("{}24-clang++", target.compiler)),
            )
            .env(format!("AR_{suffix}"), self.compiler_dir.join("llvm-ar"))
            .env(
                format!("PKG_CONFIG_{suffix}"),
                self.android.join("native/pkg-config"),
            )
            .env(
                "PKG_CONFIG_LIBDIR",
                self.gst.join(target.sdk_arch).join("lib/pkgconfig"),
            )
            .env("PKG_CONFIG_PATH", "")
            .env("PKG_CONFIG_ALLOW_CROSS", "1")
            .env("RUFIN_GSTREAMER_LINK_DIR", self.native(target).join("libs"))
            .env(
                format!("CARGO_TARGET_{}_RUSTFLAGS", suffix.to_uppercase()),
                "-C link-arg=-Wl,--no-undefined",
            );
        cargo
    }

    fn native(&self, target: &Target) -> PathBuf {
        self.android.join("build/native").join(target.abi)
    }
}

// Lints the Android build of every crate the desktop build skips or compiles differently.
fn clippy(root: &Path) -> Result<()> {
    let (toolchain, targets) = toolchain(root, "arm64-v8a")?;
    execute(
        toolchain
            .cargo(&targets[0], "clippy")
            .args([
                "--workspace",
                "--all-targets",
                "--features",
                "rufin-android/development",
            ])
            .args([
                "--exclude",
                "ui",
                "--exclude",
                "rufin",
                "--exclude",
                "rufin-controller",
                "--exclude",
                "desktop-integration",
                "--exclude",
                "windows-updater",
                "--exclude",
                "xtask",
            ]),
    )
}

fn native(root: &Path, variant: &str, distribution: &str, abis: &str) -> Result<()> {
    let (toolchain, targets) = toolchain(root, abis)?;
    let android = &toolchain.android;
    let generated = android.join("app/build/generated/rufin").join(variant);
    let profile = if variant.ends_with("Release") {
        "android-release"
    } else {
        "android"
    };
    for target in &targets {
        let gst_arch = toolchain.gst.join(target.sdk_arch);
        let native = toolchain.native(target);
        execute(
            Command::new("cmake")
                .arg("-S")
                .arg(android.join("native"))
                .arg("-B")
                .arg(&native)
                .arg(format!(
                    "-DCMAKE_TOOLCHAIN_FILE={}",
                    toolchain
                        .ndk
                        .join("build/cmake/android.toolchain.cmake")
                        .display()
                ))
                .arg(format!("-DANDROID_ABI={}", target.abi))
                .args([
                    "-DANDROID_PLATFORM=android-24",
                    "-DANDROID_STL=c++_shared",
                    "-DCMAKE_BUILD_TYPE=Release",
                ])
                .arg(format!("-DGStreamer_ROOT_DIR={}", gst_arch.display())),
        )?;
        execute(
            Command::new("cmake")
                .arg("--build")
                .arg(&native)
                .args(["--parallel", "4"]),
        )?;
        let mut cargo = toolchain.cargo(target, "build");
        cargo.args(["-p", "rufin-android", "--lib", "--profile", profile]);
        if distribution != "stable" {
            cargo.args(["--features", distribution]);
        }
        execute(&mut cargo)?;
        let library = android
            .join("build/rust")
            .join(target.rust)
            .join(profile)
            .join("librufin_android.so");
        let output = generated.join("jniLibs").join(target.abi);
        let cxx = toolchain
            .compiler_dir
            .join("../sysroot/usr/lib")
            .join(target.rust.replace("armv7", "arm"))
            .join("libc++_shared.so");
        for source in [&library, &native.join("libs/libgstreamer_android.so"), &cxx] {
            copy_file(source, &output.join(source.file_name().unwrap()))?;
        }
        copy_tree(&native.join("java"), &generated.join("java"))?;
        copy_tree(&native.join("assets"), &generated.join("assets"))?;
    }
    execute(Command::new("cargo").args([
        "build",
        "--locked",
        "-p",
        "rufin-android",
        "--features",
        "bindgen",
        "--bin",
        "rufin-bindgen",
    ]))?;
    copy_file(
        &root.join("resources/icons/hicolor/512x512/apps/app.rufin.rufin.png"),
        &generated.join("res/drawable-nodpi/app_icon.png"),
    )?;
    for provider in [
        "jellyfin",
        "emby",
        "navidrome",
        "opensubsonic",
        "plex",
        "webdav",
        "smb",
    ] {
        copy_file(
            &root.join(format!(
                "resources/icons/hicolor/64x64/apps/app.rufin.rufin.source.{provider}.png"
            )),
            &generated.join(format!("res/drawable-nodpi/source_{provider}.png")),
        )?;
    }
    for service in ["lastfm", "musicbrainz"] {
        copy_file(
            &root.join(format!(
                "resources/icons/hicolor/64x64/apps/app.rufin.rufin.external.{service}.png"
            )),
            &generated.join(format!("res/drawable-nodpi/external_{service}.png")),
        )?;
    }
    launcher_icons(root, &generated)?;
    icons(root, &generated)?;
    widget_previews(root, &generated)?;
    strings(root, &generated)
}

/// A widget's preview as a picture, drawn at build time from the shapes, colors and glyphs its
/// preview layout is made of, with lines where a placed widget has words. Launchers that draw no
/// preview layout show it, and so does Android before 12. Sizes are in dp.
struct Preview<'a> {
    root: &'a Path,
    colors: &'a std::collections::HashMap<String, String>,
    width: f32,
    height: f32,
    body: String,
    glyphs: usize,
}

impl<'a> Preview<'a> {
    /// Pixels to a dp: the picture is scaled down to the list's cell.
    const SCALE: f32 = 3.0;

    fn new(
        root: &'a Path,
        colors: &'a std::collections::HashMap<String, String>,
        width: f32,
        height: f32,
    ) -> Self {
        let mut preview = Self {
            root,
            colors,
            width,
            height,
            body: String::new(),
            glyphs: 0,
        };
        preview.rect(0.0, 0.0, width, height, 22.0, "fill");
        preview
    }

    /// A color of the preview palette as SVG paints it: `#AARRGGBB` is a color and an opacity.
    fn paint(&self, color: &str) -> String {
        let value = self.colors[color].trim_start_matches('#');
        let (alpha, rgb) = if value.len() == 8 {
            (
                u8::from_str_radix(&value[..2], 16).unwrap_or(255),
                &value[2..],
            )
        } else {
            (255, value)
        };
        format!(
            "fill=\"#{rgb}\" fill-opacity=\"{:.3}\"",
            f32::from(alpha) / 255.0
        )
    }

    fn rect(&mut self, x: f32, y: f32, width: f32, height: f32, radius: f32, color: &str) {
        let paint = self.paint(color);
        self.body.push_str(&format!(
            "<rect x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\" rx=\"{radius}\" {paint}/>"
        ));
    }

    /// A line of words: the strong one a title's, the other what stands under it.
    fn line(&mut self, x: f32, y: f32, width: f32, strong: bool) {
        let (height, color) = if strong {
            (10.0, "text")
        } else {
            (8.0, "muted")
        };
        self.rect(x, y, width, height, height / 2.0, color);
    }

    fn chip(&mut self, x: f32, y: f32, width: f32, height: f32) {
        self.rect(x, y, width, height, height / 2.0, "control");
    }

    /// A glyph of the icon set in one color: the icon is the shape the color shows through.
    fn glyph(&mut self, x: f32, y: f32, size: f32, icon: &str, color: &str) -> Result<()> {
        let path = if icon == "cover-fallback" {
            self.root
                .join("resources/icons/hicolor/symbolic/apps/app.rufin.rufin-symbolic.svg")
        } else {
            self.root.join(format!(
                "resources/icons/hicolor/scalable/actions/rufin-{icon}-symbolic.svg"
            ))
        };
        let source = fs::read_to_string(&path)?;
        let drawing = source
            .find("<svg")
            .map(|start| &source[start..])
            .ok_or("Icon has no drawing")?;
        let scale = size / svg_width(&source);
        let paint = self.paint(color);
        self.glyphs += 1;
        let id = self.glyphs;
        self.body.push_str(&format!(
            "<mask id=\"glyph{id}\" style=\"mask-type:alpha\" maskUnits=\"userSpaceOnUse\" x=\"{x}\" y=\"{y}\" width=\"{size}\" height=\"{size}\"><g transform=\"translate({x} {y}) scale({scale})\">{drawing}</g></mask><rect x=\"{x}\" y=\"{y}\" width=\"{size}\" height=\"{size}\" {paint} mask=\"url(#glyph{id})\"/>"
        ));
        Ok(())
    }

    /// A cover's place: the fallback cover the app shows.
    fn cover(&mut self, x: f32, y: f32, size: f32) -> Result<()> {
        self.rect(x, y, size, size, 8.0, "control");
        let glyph = (size * 0.75).round();
        let inset = (size - glyph) / 2.0;
        self.glyph(x + inset, y + inset, glyph, "cover-fallback", "muted")
    }

    /// The primary button: Pause on the accent.
    fn play(&mut self, x: f32, y: f32, size: f32) -> Result<()> {
        self.rect(x, y, size, size, size / 2.0, "accent");
        let glyph = if size >= 44.0 { 24.0 } else { 20.0 };
        let inset = (size - glyph) / 2.0;
        self.glyph(x + inset, y + inset, glyph, "media-playback-pause", "text")
    }

    /// A titled widget's head: its glyph, its name and, where it opens a page, the arrow.
    fn head(&mut self, icon: &str, name: f32, more: bool) -> Result<()> {
        self.glyph(12.0, 12.0, 16.0, icon, "text")?;
        self.line(36.0, 15.0, name, true);
        if more {
            self.glyph(self.width - 28.0, 12.0, 16.0, "go-next", "muted")?;
        }
        Ok(())
    }

    fn write(self, generated: &Path, name: &str) -> Result<()> {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\" viewBox=\"0 0 {} {}\">{}</svg>",
            self.width * Self::SCALE,
            self.height * Self::SCALE,
            self.width,
            self.height,
            self.body
        );
        let tree = resvg::usvg::Tree::from_data(svg.as_bytes(), &resvg::usvg::Options::default())?;
        let size = tree.size();
        let mut image =
            resvg::tiny_skia::Pixmap::new(size.width().ceil() as u32, size.height().ceil() as u32)
                .ok_or("Could not allocate a widget preview")?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::identity(),
            &mut image.as_mut(),
        );
        let picture = image.encode_png()?;
        let output = generated
            .join("res/drawable-nodpi")
            .join(format!("widget_preview_{name}_image.png"));
        fs::create_dir_all(output.parent().ok_or("Preview directory is missing")?)?;
        if fs::read(&output).ok().as_deref() != Some(picture.as_slice()) {
            fs::write(output, picture)?;
        }
        Ok(())
    }
}

/// The widgets' preview pictures, in the palette their preview layouts take from the app's
/// resources.
fn widget_previews(root: &Path, generated: &Path) -> Result<()> {
    let resources = fs::read_to_string(root.join("android/app/src/main/res/values/colors.xml"))?;
    let document = roxmltree::Document::parse(&resources)?;
    let colors = document
        .descendants()
        .filter(|node| node.has_tag_name("color"))
        .filter_map(|node| {
            let name = node.attribute("name")?.strip_prefix("widget_preview_")?;
            Some((name.to_owned(), node.text()?.trim().to_owned()))
        })
        .collect::<std::collections::HashMap<_, _>>();
    let new = |width, height| Preview::new(root, &colors, width, height);

    let mut bar = new(320.0, 72.0);
    bar.cover(12.0, 10.0, 52.0)?;
    bar.line(76.0, 22.0, 96.0, true);
    bar.line(76.0, 40.0, 72.0, false);
    bar.glyph(184.0, 24.0, 24.0, "media-skip-backward", "text")?;
    bar.play(220.0, 14.0, 44.0)?;
    bar.glyph(276.0, 24.0, 24.0, "media-skip-forward", "text")?;
    bar.write(generated, "now_playing")?;

    let mut queue = new(320.0, 330.0);
    queue.cover(12.0, 12.0, 72.0)?;
    queue.line(96.0, 32.0, 120.0, true);
    queue.line(96.0, 50.0, 90.0, false);
    queue.glyph(12.0, 106.0, 24.0, "heart-filled", "accent")?;
    queue.glyph(80.0, 106.0, 24.0, "media-skip-backward", "text")?;
    queue.play(138.0, 96.0, 44.0)?;
    queue.glyph(216.0, 106.0, 24.0, "media-skip-forward", "text")?;
    queue.glyph(284.0, 106.0, 24.0, "shuffle", "text")?;
    for chip in 0..3 {
        let x = 12.0 + chip as f32 * 102.0;
        queue.chip(x, 152.0, 92.0, 36.0);
        queue.line(x + 22.0, 166.0, 48.0, chip == 0);
    }
    queue.rect(0.0, 200.0, 320.0, 1.0, 0.0, "control");
    for row in 0..3 {
        let top = 201.0 + row as f32 * 43.0;
        if row == 0 {
            queue.rect(0.0, top, 320.0, 43.0, 0.0, "control");
        }
        queue.cover(12.0, top + 5.0, 32.0)?;
        queue.line(56.0, top + 11.0, 110.0, true);
        queue.line(56.0, top + 26.0, 76.0, false);
        queue.line(284.0, top + 18.0, 24.0, false);
    }
    queue.write(generated, "queue")?;

    let mut shelf = new(320.0, 146.0);
    shelf.head("bookmark-filled", 60.0, true)?;
    for tile in 0..4 {
        let x = 12.0 + tile as f32 * 76.0;
        shelf.cover(x, 40.0, 68.0)?;
        shelf.line(x + 12.0, 118.0, 44.0, false);
    }
    shelf.write(generated, "shelf")?;

    let mut mixes = new(320.0, 188.0);
    mixes.head("dice", 76.0, true)?;
    for (index, (icon, name)) in [
        ("dice", 56.0),
        ("clock-plus", 84.0),
        ("leaf", 74.0),
        ("fire", 60.0),
        ("heart-filled", 62.0),
        ("magic-wand", 88.0),
    ]
    .into_iter()
    .enumerate()
    {
        let x = 12.0 + (index % 2) as f32 * 152.0;
        let y = 40.0 + (index / 2) as f32 * 48.0;
        mixes.chip(x, y, 144.0, 40.0);
        mixes.glyph(x + 12.0, y + 10.0, 20.0, icon, "accent")?;
        mixes.line(x + 38.0, y + 15.0, name, true);
    }
    mixes.write(generated, "quick_mix")?;

    let mut lyrics = new(320.0, 180.0);
    lyrics.cover(12.0, 12.0, 32.0)?;
    lyrics.line(56.0, 24.0, 120.0, false);
    lyrics.play(272.0, 10.0, 36.0)?;
    lyrics.line(12.0, 86.0, 150.0, false);
    lyrics.rect(12.0, 104.0, 230.0, 12.0, 6.0, "text");
    lyrics.line(12.0, 128.0, 120.0, false);
    lyrics.write(generated, "lyrics")?;

    let mut listening = new(160.0, 180.0);
    listening.head("activity-overview", 76.0, false)?;
    listening.cover(12.0, 74.0, 64.0)?;
    listening.line(12.0, 146.0, 56.0, false);
    listening.line(12.0, 160.0, 96.0, true);
    listening.write(generated, "listening")
}

/// The texts Android reads from the app's resources, where the app's own catalogs do not reach:
/// the names and descriptions a launcher's widget picker shows, a Quick Settings tile's name,
/// and what a widget or a tile says while Rufin does not run. Each is a message of the
/// catalogs, by its resource's name.
pub(crate) const RESOURCE_STRINGS: [(&str, &str); 27] = [
    ("widget_now_playing", "Now Playing"),
    (
        "widget_now_playing_description",
        "Resizes from a bar to the queue",
    ),
    ("widget_queue", "Queue"),
    ("widget_queue_description", "What plays and what comes next"),
    ("widget_shelf", "Shelf"),
    (
        "widget_shelf_description",
        "Saved, a Home section or stations",
    ),
    ("widget_quick_mix", "Quick Mix"),
    ("widget_quick_mix_description", "Home's mixes, one tap each"),
    ("widget_lyrics", "Lyrics"),
    ("widget_lyrics_description", "The line being sung"),
    ("widget_listening", "Listening"),
    ("widget_listening_description", "Your tops of the month"),
    ("tile_sleep_timer", "Sleep timer"),
    ("tile_auto_dj", "Auto DJ"),
    // What a widget and a tile say before Rufin runs, when its catalogs are not read yet.
    ("widget_play", "Play"),
    ("tile_on", "On"),
    ("tile_off", "Off"),
    ("tile_nothing", "Nothing playing"),
    // What a widget's preview in the launcher's list shows in a real one's place.
    ("preview_saved", "Saved"),
    ("preview_random", "Random"),
    ("preview_recently_added", "Recently added"),
    ("preview_never_played", "Never played"),
    ("preview_on_repeat", "On repeat"),
    ("preview_favorites", "Favorites"),
    ("preview_new_unplayed", "New and unplayed"),
    ("preview_top_artist", "Top artist"),
    ("preview_room", "Room"),
];

/// A catalog's translated messages: singular ones with a translation that is not fuzzy.
fn catalog_messages(catalog: &str) -> std::collections::HashMap<String, String> {
    fn quoted(line: &str) -> String {
        let text = line.trim();
        let text = text.strip_prefix('"').unwrap_or(text);
        let text = text.strip_suffix('"').unwrap_or(text);
        let mut plain = String::new();
        let mut characters = text.chars();
        while let Some(character) = characters.next() {
            match character {
                '\\' => match characters.next() {
                    Some('n') => plain.push('\n'),
                    Some('t') => plain.push('\t'),
                    Some(other) => plain.push(other),
                    None => {}
                },
                other => plain.push(other),
            }
        }
        plain
    }
    let mut messages = std::collections::HashMap::new();
    for entry in catalog.split("\n\n") {
        if entry.contains("#, fuzzy") || entry.contains("msgid_plural") {
            continue;
        }
        let (mut id, mut text, mut field) = (String::new(), String::new(), 0);
        for line in entry.lines() {
            if let Some(rest) = line.strip_prefix("msgid ") {
                field = 1;
                id = quoted(rest);
            } else if let Some(rest) = line.strip_prefix("msgstr ") {
                field = 2;
                text = quoted(rest);
            } else if line.starts_with('"') {
                match field {
                    1 => id.push_str(&quoted(line)),
                    2 => text.push_str(&quoted(line)),
                    _ => {}
                }
            } else if !line.starts_with('#') {
                field = 0;
            }
        }
        if !id.is_empty() && !text.is_empty() {
            messages.insert(id, text);
        }
    }
    messages
}

/// A catalog's language as Android names a resource directory: `pt_BR` is `values-pt-rBR`, and
/// `zh_Hans`, a script, is `values-b+zh+Hans`. Android keeps the codes Java had for Indonesian,
/// Hebrew and Yiddish.
fn values_directory(language: &str) -> String {
    match language.split_once('_') {
        None => format!(
            "values-{}",
            match language {
                "id" => "in",
                "he" => "iw",
                "yi" => "ji",
                other => other,
            }
        ),
        Some((language, region)) if region.len() == 2 => format!("values-{language}-r{region}"),
        Some((language, script)) => format!("values-b+{language}+{script}"),
    }
}

fn strings(root: &Path, generated: &Path) -> Result<()> {
    let write = |directory: &str, text: &dyn Fn(&str) -> String| -> Result<()> {
        let mut resources = String::from("<resources>\n");
        for (name, message) in RESOURCE_STRINGS {
            let escaped = text(message)
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('"', "\\\"");
            resources.push_str(&format!("    <string name=\"{name}\">{escaped}</string>\n"));
        }
        resources.push_str("</resources>\n");
        let output = generated.join("res").join(directory).join("strings.xml");
        fs::create_dir_all(output.parent().ok_or("String directory is missing")?)?;
        if fs::read_to_string(&output).ok().as_deref() != Some(resources.as_str()) {
            fs::write(output, resources)?;
        }
        Ok(())
    };
    write("values", &|message| message.to_owned())?;
    for entry in fs::read_dir(root.join("locales"))? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "po") {
            continue;
        }
        let language = path
            .file_stem()
            .and_then(OsStr::to_str)
            .ok_or("Invalid catalog filename")?;
        let messages = catalog_messages(&fs::read_to_string(&path)?);
        // A message the catalog has not translated yet shows as it is written.
        write(&values_directory(language), &|message| {
            messages
                .get(message)
                .cloned()
                .unwrap_or_else(|| message.to_owned())
        })?;
    }
    Ok(())
}

/// Layers for the adaptive launcher icons, on the 108 dp canvas at 4x: the colored icon and the
/// symbolic glyph in each tile's color, sized to stay inside every launcher's mask.
fn launcher_icons(root: &Path, generated: &Path) -> Result<()> {
    let apps = root.join("resources/icons/hicolor");
    let colored = fs::read_to_string(apps.join("scalable/apps/app.rufin.rufin.svg"))?;
    let symbolic = fs::read_to_string(apps.join("symbolic/apps/app.rufin.rufin-symbolic.svg"))?;
    for (name, svg, size) in [
        ("launcher_colored_foreground", colored, 232.0),
        (
            "launcher_glyph_light",
            symbolic.replacen("<svg ", "<svg color=\"#ffffff\" ", 1),
            176.0,
        ),
        (
            "launcher_glyph_dark",
            symbolic.replacen("<svg ", "<svg color=\"#252525\" ", 1),
            176.0,
        ),
    ] {
        let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default())?;
        let (width, height) = (tree.size().width(), tree.size().height());
        let scale = size / width.max(height);
        let mut image =
            resvg::tiny_skia::Pixmap::new(432, 432).ok_or("Could not allocate launcher icon")?;
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
                (432.0 - width * scale) / 2.0,
                (432.0 - height * scale) / 2.0,
            ),
            &mut image.as_mut(),
        );
        let png = image.encode_png()?;
        let output = generated
            .join("res/drawable-nodpi")
            .join(format!("{name}.png"));
        if fs::read(&output).ok() != Some(png.clone()) {
            fs::create_dir_all(output.parent().ok_or("Icon output directory is missing")?)?;
            fs::write(output, png)?;
        }
    }
    Ok(())
}

/// The width an SVG declares on its root element, in its own units; 16 where it declares none.
fn svg_width(svg: &str) -> f32 {
    svg.find("<svg")
        .and_then(|start| {
            let tag = &svg[start..start + svg[start..].find('>')?];
            let value = &tag[tag.find(" width=\"")? + 8..];
            let digits: String = value
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            digits.parse().ok()
        })
        .unwrap_or(16.0)
}

fn icons(root: &Path, generated: &Path) -> Result<()> {
    let mut paths = fs::read_dir(root.join("resources/icons/hicolor/scalable/actions"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    paths.push(root.join("resources/icons/hicolor/symbolic/apps/app.rufin.rufin-symbolic.svg"));
    let mut mapping = String::from(
        "package app.rufin.rufin\n\ninternal data class RufinIconResource(val drawable: Int, val glyphScale: Float, val glyphX: Float, val glyphY: Float, val canvas: Float)\n\ninternal val rufinIconResources = mapOf(\n",
    );
    for path in paths {
        if path.extension().is_none_or(|extension| extension != "svg") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("Invalid icon filename")?;
        let name = if name == "app.rufin.rufin-symbolic" {
            "rufin-cover-fallback-symbolic"
        } else {
            name
        };
        let resource = name.replace('-', "_");
        let output = generated
            .join("res/drawable-nodpi")
            .join(format!("{resource}.png"));
        let modified = fs::metadata(&path)?.modified()?;
        if fs::metadata(&output)
            .and_then(|metadata| metadata.modified())
            .ok()
            != Some(modified)
        {
            let tree =
                resvg::usvg::Tree::from_data(&fs::read(&path)?, &resvg::usvg::Options::default())?;
            let size = tree.size();
            let mut image =
                resvg::tiny_skia::Pixmap::new(96, 96).ok_or("Could not allocate icon")?;
            let scale = 96.0 / size.width().max(size.height());
            resvg::render(
                &tree,
                resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(
                    (96.0 - size.width() * scale) / 2.0,
                    (96.0 - size.height() * scale) / 2.0,
                ),
                &mut image.as_mut(),
            );
            fs::create_dir_all(output.parent().ok_or("Icon output directory is missing")?)?;
            image.save_png(&output)?;
            fs::File::options()
                .write(true)
                .open(&output)?
                .set_modified(modified)?;
        }
        let image = resvg::tiny_skia::Pixmap::load_png(&output)?;
        let width = image.width();
        let height = image.height();
        let (left, top, right, bottom) = image
            .pixels()
            .iter()
            .enumerate()
            .filter(|(_, pixel)| pixel.alpha() != 0)
            .map(|(index, _)| {
                let x = index as u32 % width;
                let y = index as u32 / width;
                (x, y, x + 1, y + 1)
            })
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
            .unwrap_or((0, 0, width, height));
        let span = (right - left).max(bottom - top) as f32;
        let scale = width as f32 / span;
        // Bounding box centering shifts the triangle's center of mass.
        let (x, y) = if name == "rufin-media-playback-start-symbolic" {
            let (weight, horizontal, vertical) = image.pixels().iter().enumerate().fold(
                (0.0f64, 0.0, 0.0),
                |(weight, horizontal, vertical), (index, pixel)| {
                    let alpha = f64::from(pixel.alpha());
                    (
                        weight + alpha,
                        horizontal + alpha * (f64::from(index as u32 % width) + 0.5),
                        vertical + alpha * (f64::from(index as u32 / width) + 0.5),
                    )
                },
            );
            (
                (width as f64 / 2.0 - horizontal / weight) as f32 / span,
                (height as f64 / 2.0 - vertical / weight) as f32 / span,
            )
        } else {
            (
                (width as f32 - (left + right) as f32) / (2.0 * span),
                (height as f32 - (top + bottom) as f32) / (2.0 * span),
            )
        };
        // An icon drawn on more than the 16 px grid keeps its body at the grid's size and its extras in
        // the margin; drawn `canvas` times its box, the body matches the icons beside it.
        let canvas = svg_width(&fs::read_to_string(&path)?) / 16.0;
        mapping.push_str(&format!(
            "    \"{name}\" to RufinIconResource(R.drawable.{resource}, {scale:.6}f, {x:.6}f, {y:.6}f, {canvas:.6}f),\n"
        ));
    }
    mapping.push_str(")\n");
    // Icons whose source is gone.
    for entry in fs::read_dir(generated.join("res/drawable-nodpi"))? {
        let path = entry?.path();
        let resource = path.file_stem().and_then(OsStr::to_str).unwrap_or_default();
        if resource.starts_with("rufin_") && !mapping.contains(&format!("R.drawable.{resource},")) {
            fs::remove_file(&path)?;
        }
    }
    let output = generated.join("icons/app/rufin/rufin/IconResources.kt");
    fs::create_dir_all(output.parent().ok_or("Icon mapping directory is missing")?)?;
    if fs::read_to_string(&output).ok().as_deref() != Some(mapping.as_str()) {
        fs::write(output, mapping)?;
    }
    Ok(())
}

fn copy_file(source: &Path, destination: &Path) -> Result<()> {
    let metadata = source.metadata()?;
    if let Ok(existing) = destination.metadata()
        && existing.len() == metadata.len()
        && existing.modified()? == metadata.modified()?
    {
        return Ok(());
    }
    fs::create_dir_all(destination.parent().unwrap())?;
    fs::copy(source, destination)?;
    fs::File::options()
        .write(true)
        .open(destination)?
        .set_modified(metadata.modified()?)?;
    Ok(())
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let target = destination.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            copy_file(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Installs the Devel debug build on the connected device, or on the running emulator when asked:
/// an emulator that happens to be up never takes the device's build. A device installs for its
/// main user alone; an emulator for the user in front of it, the driver on Android Automotive.
fn install(root: &Path, emulator: bool) -> Result<()> {
    let devices = command_stdout("adb", ["devices"])?;
    let online = devices
        .lines()
        .filter_map(|line| {
            let (id, status) = line.split_once('\t')?;
            (status.trim() == "device").then_some(id)
        })
        .collect::<Vec<_>>();
    let requested = env::var("ANDROID_SERIAL").ok();
    let serial = if let Some(serial) = requested.as_deref() {
        if !online.contains(&serial) {
            return Err(
                "ANDROID_SERIAL does not identify an authorized, online ADB connection.".into(),
            );
        }
        serial
    } else {
        *online
            .iter()
            .find(|id| id.starts_with("emulator-") == emulator)
            .ok_or(if emulator {
                "No Android emulator is running."
            } else {
                "No authorized, online ADB device is connected."
            })?
    };
    let abi = command_stdout(
        "adb",
        ["-s", serial, "shell", "getprop", "ro.product.cpu.abi"],
    )?;
    let abi = abi.trim();
    build(root, "development", Some(abi))?;
    let apk = root
        .join(".local/artifacts")
        .join(format!("Rufin.Devel-{abi}.apk"));
    execute(
        Command::new("adb")
            .args([
                "-s",
                serial,
                "install",
                "--user",
                if emulator { "current" } else { "0" },
                "-r",
            ])
            .arg(apk),
    )
}
