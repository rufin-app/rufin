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

AI-assisted development is welcome in this repository. This does not apply to autonomous agents. If I can tell that a PR was created without much human supervision, I will likely not want to engage with it. I expect the work to be checked with tools under `scripts/` in running apps.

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
[BUILDING.md](BUILDING.md).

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

Linux builds and checks then run in the container, while `just run` and macOS and Windows
builds stay on the host. Flatpak builds use a privileged container for nested sandboxing, and RPM
builds mount the host's container engine socket, which can control the engine, only during their
command. Finished artifacts go to `.local/artifacts`. `just container shell` opens a shell in it,
`just container disable` returns commands to the host and `just container reset` clears its state.

A binary built in the container runs only on a host at least as new as its
Fedora base, with GTK, libadwaita and the GStreamer plugins installed. To run
Rufin without installing them, `just install flatpak` builds the development app
as a Flatpak and installs it for your user, next to a released Rufin.

### Android

Android development runs on Linux or macOS and needs the Android SDK at the versions in
`android/sdk.toml`.

On x86_64 Linux with Nix, `nix develop .#android` is the whole setup: it is the default shell plus
that SDK, emulator included, from nixpkgs, and it works on NixOS too. Entering it accepts the
Android SDK licence. A version that nixpkgs does not carry yet keeps the shell from opening until
nixpkgs has it.

Otherwise get the SDK from the
[command-line tools](https://developer.android.com/studio#command-line-tools-only) or
[Android Studio](https://developer.android.com/studio). Set `ANDROID_HOME` to the SDK directory if
it is not `~/Android/Sdk`. With the command-line tools, unpack them into
`cmdline-tools/latest` there, then install the packages Rufin builds against, in the
development container when it is set up:

```bash
just install android-sdk
```

Android Studio's SDK Manager installs them too: tick Show Package Details under SDK Tools to pick
the NDK version.

On Linux with the development container set up, that is all: Android commands run in the
container against your SDK and `~/.android`, and reach the host's adb server. Otherwise install rustup, a JDK 17 or newer, `just`, CMake 3.25 or
newer, Make, `pkg-config`, gettext, curl, tar and xz (on Linux, `nix develop` provides them).
The first build adds Rust's Android targets with rustup.

The first build downloads the GStreamer Android SDK into `android/.toolchains`.

Run `just test android` for JVM unit tests, Android lint and Clippy, without an emulator.
Run `just build apk` to build the development APK.

`scripts/emu.py` runs an emulator without a window and drives Rufin on it; `scripts/emu.py --help`
lists its commands. It needs the Android SDK with its command-line tools: the first start creates
the emulator `RufinAOSP35`, downloading its Android 35 image unless the SDK has it, as the android
shell's does. Set `RUFIN_AVD` to use another AVD.

## Project structure

The top of each crate's `lib.rs` says what it owns.

The `web/` directory contains the browser interface: Askama templates,
HTMX, JavaScript and CSS. Assets are bundled into the executable.
The HTTP command reference is in `crates/web/src/help.json` and served by `GET /api`.

## Development commands

```bash
just build # builds the native binary, macOS disk image, or Windows installer
just build release # builds the macOS disk image or Windows installer with the stable app identity
just build headless # builds the headless development executable
just build apk [arm64-v8a] # builds the development Android APKs, one per ABI or only the one named; apk-release builds the release ones
just install android # builds the development APK for the connected device and installs it, retaining app data
just install android-sdk # installs the Android SDK packages Rufin builds against
just install flatpak # builds the development Flatpak and installs it for your user
just build arch # builds the Arch package
just build flatpak # builds the development Flatpak; flatpak-release builds the release one
just build rpm [arm] # builds Fedora RPMs for x86_64, or AArch64
just clean # clears Rufin build state while keeping finished artifacts
just generate # formats Rust code and regenerates the translation template and Flatpak Cargo sources
just lint # checks the commits since origin/master, not uncommitted changes: whitespace, dependency policy, formatting, the translation template and Clippy
just run # runs the development app on the host
just run headless # runs the headless development executable on the host
just run headless --listen # also enables browser and HTTP API access, with the profile's access token or RUFIN_API_TOKEN
podman build -t rufin . # builds the container image from the root Dockerfile (docker build works the same)
just run flatpak # installs or updates the development Flatpak for your user and starts it
just test # runs the test suite
just test android # runs Android development unit tests, lint and Clippy without an emulator
```

The packaged executable also supports `rufin --headless [--listen]`.
On Windows, use `start /wait "" rufin.exe --headless` in Command Prompt to wait
for it to exit. `just run headless` runs the separate GTK-free executable.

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
`ast-grep` (which CI runs by default) is used when available.

To enable the debug logging, refer to [Debug logging](https://rufin.app/docs/getting-started/troubleshooting#debug-logging).
