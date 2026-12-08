# Contributing

Thank you for your interest in contributing to Rufin! 

Contributions are welcome for:

- Documentation: additions, screenshots (should follow [Flathub guidelines](https://docs.flathub.org/docs/for-app-authors/metainfo-guidelines/quality-guidelines)) and more
- Packaging: editing current methods or adding new ones; `xtask` crate should be checked
- Bug fixes: if you want to patch a bug, please clearly explain how to reproduce it in your PR
- New features: You can open an issue/discussion beforehand unless you want to make it a surprise!
- UX improvements

For translations, you can visit [Weblate](https://hosted.weblate.org/projects/rufin/app/) instead.

## For issues

Please make sure your issue falls within an existing category, or if it does not, it is still about the same problem. You are welcome and encouraged to create separate issues if not.

### Design

Rufin runs on several platforms and has its own design, so looking different from GNOME or other apps is not a bug. Ideas to change the design are welcome as feature requests. Ignoring a system setting, like button layout or dark mode, is a bug.

## LLM Policy

AI-assisted development is welcome in this repository. This does not apply to autonomous agents. If I can tell that a PR was created without much human supervision, I will likely not want to engage with it. 

In general, respect humans. Conversation must be done between humans, I absolutely do not like reading any issue/comment and such written by an LLM. There is no requirement for perfect English, I would prefer reading broken English over verbose hallucinated text. If your English is not at the level you can describe the issue, you can use [a direct translation tool](https://libretranslate.com/) or at least tell your LLM to directly translate what you want to say, instead of sending an overly verbose wall of text.

If you have encountered a bug, you are free (and encouraged) to open an issue; but do not ask an LLM to find bugs just to open an issue without reproducing it yourself. This is derivable from the first sentence of the policy.

If you use an LLM for contribution, then you are fully responsible of the code it generates, and you must make sure it fits these guidelines. LLMs should not edit any human facing part on its on own, absolutely not the translations. 

You should definitely not do any LLM advertisement, neither in conversations or commits. LLMs can not be held accountable, hence they must not sign anything off.

Instructions for coding agents are in [AGENTS.md](AGENTS.md).

## Pull Requests


For commit names and PRs, we prefer [Scoped Commits](https://scopedcommits.com/).

Please do not change strings without a strong motivation, since this means more work for translators. 

It is preferable that a prior conversation was done before the PR through a channel, or it closes an issue. You can open such an issue yourself as well, which would likely save a lot of time for the both sides if we reach an agreement on the scope. If the change is straightforward enough that a direct PR saves more time, this can be skipped. 

Please keep your pull requests scoped. If it affects 2 unrelated areas, it is better to split PRs. We have a PR-centric workflow and usually most PRs have an issue they adress. Hence it might be to your benefit to use `git blame` and see if the code you are changing was adressing an issue, which helps to prevent a regression. 

Try to attach screenshots or examples if applicable. Talk about your motivation and what you tested, what you did not test and if you are unsure whether this affects something else.

## Development environment

Native development uses CMake 3.25 or newer and Ninja. For the complete host
package requirements, see
[README.md#building-locally](README.md#building-locally).

If you have nix available, it is easier to:

```bash
git clone https://github.com/rufin-app/rufin.git
cd Rufin
nix develop
```

The cache for `master` and release tags is available through Cachix:

```bash
nix-shell -p cachix --run "cachix use rufin"
```

If you do not want to install Linux dependencies on your host, Rufin also provides
a Fedora development container, the same environment CI uses. It can run checks
and build the Linux app, Arch package, Flatpak, RPMs and, with your Android SDK, the
Android app, but it cannot start Rufin or build the native macOS and Windows packages.

```bash
just container setup
```

A binary built in the container runs only on a host at least as new as its
Fedora base, with GTK, libadwaita and the GStreamer plugins installed. To run
Rufin without installing them, `just install flatpak` builds the development app
as a Flatpak and installs it for your user, next to a released Rufin.

### Android

Android development runs on Linux or macOS and needs the Android SDK, from the
[command-line tools](https://developer.android.com/studio#command-line-tools-only) or
[Android Studio](https://developer.android.com/studio). Set `ANDROID_HOME` to the SDK directory if
it is not `~/Android/Sdk`. With the command-line tools, unpack them into
`cmdline-tools/latest` there, then install the packages Rufin builds against, in the
development container when it is set up:

```bash
just install android-sdk
```

Android Studio's SDK Manager installs the same packages: platform 37.2, build-tools 36.1.0, NDK
29.0.14206865 and platform-tools; tick Show Package Details to pick these versions.

On Linux with the development container set up, that is all: Android commands run in the
container against your SDK. Otherwise install rustup, a JDK 17 or newer, `just`, CMake 3.25 or
newer, Make, `pkg-config`, gettext, curl, tar and xz (on Linux, `nix develop` provides them), then:

```bash
rustup target add aarch64-linux-android armv7-linux-androideabi x86_64-linux-android
```

The first build downloads GStreamer 1.28.9 into `android/.toolchains/gstreamer-1.28.9`
and reuses it afterward. Outside the container, set `GSTREAMER_ROOT_ANDROID` or `gstreamer.dir`
in `android/local.properties` to use an existing GStreamer SDK; that file also accepts `sdk.dir`
for the Android SDK.

Run `just test android` for JVM unit tests, Android lint and Clippy, without an emulator.
Run `just build apk` to build the development APK.

## Project structure

Rufin's crates try to follow a product ownership model. The goal is to separate parts that can grow vertically (or parts we want to scale) and work on them independently, while only doing minimal or no work for their integration with other parts.

| Crate | What it is for |
| :--- | :--- |
| `app-identity` | single-file crate to separate development builds |
| `artwork` | artwork selection, loading, and caching |
| `audio-processing` | waveform, loudness, transcoding and spectrum analysis |
| `desktop-integration` | desktop media controls, notifications, the tray, and Discord IPC |
| `library` | music items, listening activity, and the database |
| `localization` | translation tooling and locales |
| `lyrics` | lyrics documents, parsing, lookup and reading aids |
| `metadata-lookup` | external metadata and artwork lookups |
| `names` | name folding and comparison keys, artist credits and title versions |
| `playback` | the playback backend contract, output facts and the playback views clients draw |
| `playback-cast` | UPnP, Google Cast and Plex casting outputs |
| `playback-gstreamer` | the GStreamer playback backend |
| `process-memory` | allocator setup and memory reclaim on Linux |
| `rufin` | executable startup, desktop paths, backend construction and native observers |
| `rufin-android` | the Android client's Rust side and its UniFFI exports to Kotlin |
| `rufin-core` | shared application runtime, operations, settings, sources, the queue and playback decisions |
| `rufin-connect` | Connect networking, pairing, and profile synchronization|
| `rufin-controller` | headless executable with optional HTTP access |
| `secrets` | storage for credentials and service keys |
| `sources` | source-specific operations |
| `ui` | the GTK desktop client: window composition, pages, player, menus, editors, preferences and resources |
| `web` | HTTP routes, server lifetime and embedded browser presentation |
| `windows-updater` | automatic windows updates from .exe |
| `xtask` | development and packaging commands |

The `web/` directory contains the browser interface: Askama templates,
HTMX, JavaScript and CSS. Assets are bundled into the executable.
The HTTP command reference is in `crates/web/src/help.json` and served by `GET /api`.

## Development commands

```bash
just build # builds the native binary, macOS disk image, or Windows installer
just build release # builds the macOS disk image or Windows installer with the stable app identity
just build headless # builds the headless development executable
just build apk # builds the debug Android APKs, one per ABI, with the development app identity
just build apk-release # builds the optimized Android release APKs, one per ABI, with the stable app identity
just build apk arm64-v8a # builds only one ABI; apk-release takes one too
just install android # builds the development APK for the connected device and installs it, retaining app data
just install android emulator # the same on the running emulator
just install android-sdk # installs the Android SDK packages Rufin builds against
just install flatpak # builds the development Flatpak and installs it for your user
just build arch # builds the Arch package
just build flatpak # builds the development Flatpak
just build flatpak-release # builds the release Flatpak
just build rpm # builds Fedora RPMs for x86_64
just build rpm arm # builds Fedora RPMs for AArch64
just clean # clears Rufin build state while keeping finished artifacts
just debug # runs the development app on the host
just debug headless # runs the headless development executable on the host
just debug headless --listen # also enables browser and HTTP API access; requires RUFIN_API_TOKEN
just fmt # formats Rust code
just generate # formats Rust code and regenerates the translation template and Flatpak Cargo sources
just lint # checks the commits since origin/master, not uncommitted changes: whitespace, dependency policy, formatting, the translation template and Clippy
just test # runs the test suite
just test android # runs Android development unit tests, lint and Clippy without an emulator
just i18n # regenerates the shared desktop and web translation template
just i18n --check # checks the translation template without changing it
```

The packaged executable also supports `rufin --headless [--listen]`.
On Windows, use `start /wait "" rufin.exe --headless` in Command Prompt to wait
for it to exit. `just debug headless` runs the separate GTK-free executable.

To run the full check suite:

```bash
just ci
```

Before running tests on macOS or Windows, prepare and verify the playback plugins
from the repository root:

```bash
cmake --preset development
cmake --build --preset development --target rufin-runtime-check
```

On macOS, set these variables in the terminal used to run tests or direct Cargo
commands:

```bash
export GETTEXT_DIR="$(brew --prefix gettext)"
export GST_PLUGIN_PATH="$PWD/.local/build/cmake/development/gst-plugins"
```

This selects the same gettext runtime as GTK and loads the GME, OpenMPT, and
WavPack plugins built by CMake. Installed macOS app bundles include and load
these plugins automatically.

Edit native dependencies in the package definition for each platform. After changing
`packaging/aur/rufin-git/PKGBUILD`, run `makepkg --printsrcinfo > .SRCINFO` from that
directory in an Arch build environment.

Broader native checks additionally need rustfmt, clippy, cargo-deny, and `msgfmt`
from gettext.
`cargo-nextest` and `ast-grep` (which CI runs by default) are used when available.

To enable the debug logging, refer to [README.md#troubleshooting](README.md#troubleshooting).

Most commands work the same for local and container development. Linux builds, formatting,
test, and check commands use the host by default or the development container after it
is set up; macOS and Windows package builds always run on their matching host. Android commands
mount your Android SDK and `~/.android`, and use the host network to reach its adb server. Flatpak uses a
privileged container for nested sandboxing only during that command. RPM mounts the selected host
engine socket only during its command; that socket can control the engine. Disposable package work
is kept under `.local/build`, container state under `.local/container`, and finished artifacts under
`.local/artifacts`. Use `just container shell` for an interactive shell, `just container disable` to
return commands to the host, or `just container reset` to clear the container state. `just debug`
always runs on the host and is unavailable inside the container shell.

