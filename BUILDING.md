# Building Musid

<p>
  <a href="Cargo.toml"><img alt="Rust 1.96+" src="https://img.shields.io/badge/rust-1.96%2B-f74c00?logo=rust"></a>
  <a href="https://gstreamer.freedesktop.org/"><img alt="GStreamer 1.26+" src="https://img.shields.io/badge/GStreamer-1.26%2B-3584E4?logo=gstreamer&amp;logoColor=white&amp;labelColor=2E3436"></a>
</p>

Start by cloning the repository. You can build Musid natively or use its Linux development container if you want to keep dependencies outside of your system and have Docker or Podman available.

```bash
git clone https://github.com/emoeem/musid.git
cd musid
```

## Development container

```bash
just container setup
just build
```

This makes just commands go through the container development. If you want to build natively instead after running this one, use `just container disable`.

## Native build

Building Musid requires Rust 1.96 or newer, CMake 3.25 or newer, Ninja,
pkg-config, GTK 4.20 or newer, libadwaita 1.9 or newer, and GStreamer 1.26 or
newer. Packaging and translation checks additionally require `msgfmt` from gettext.

**Arch Linux:**

```bash
sudo pacman -S --needed \
  base-devel rust cargo cmake ninja just pkgconf gettext gtk4 libadwaita \
  gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
  gst-plugins-ugly gst-libav
```

**Debian Linux:**
Forky (Testing) is currently required to get GTK 4.20 or newer. Trixie (Stable) only has 4.18.

```bash
sudo apt install --no-install-recommends \
    rustc cargo cmake ninja-build pkgconf just gettext \
    libglib2.0-dev libgtk-4-dev libadwaita-1-dev gstreamer1.0-tools \
    gstreamer1.0-plugins-bad libgstreamer1.0-dev \
    libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev
```

**Fedora:**

```bash
sudo dnf install \
  rust cargo cmake ninja-build just pkgconf-pkg-config gettext gtk4-devel \
  libadwaita-devel gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-base gstreamer1-plugins-good \
  gstreamer1-plugins-bad-free gstreamer1-plugins-bad-free-extras \
  gstreamer1-plugins-ugly-free gstreamer1-plugin-libav
```

For additional codecs, install the matching GStreamer plugins.

**Windows:** Windows builds run natively in MSYS2: the UCRT64 environment on x64 and the
CLANGARM64 environment on Windows on Arm. From that environment's terminal, use MSYS2's
`pacman.exe` to install the build and packaging dependencies. MSYS2 builds NSIS for x64 only,
so both use the UCRT64 one:

```bash
p="$MINGW_PACKAGE_PREFIX"
pacman -S --needed base-devel git mingw-w64-ucrt-x86_64-nsis \
  "$p"-{adwaita-icon-theme,cmake,gdk-pixbuf2,gettext-runtime,gettext-tools} \
  "$p"-{gst-libav,gst-plugins-bad,gst-plugins-base,gst-plugins-good} \
  "$p"-{gst-plugins-ugly,gstreamer,gtk4,hicolor-icon-theme,libadwaita} \
  "$p"-{just,ninja,perl,pkgconf,rust,shared-mime-info,toolchain,wavpack}
```

**macOS:**

```bash
brew install \
  rust cmake just pkgconf gettext gtk4 libadwaita gstreamer \
  librsvg game-music-emu libnice-gstreamer libopenmpt libsoup meson ninja openssl@3 wavpack
```

**Building:** After you installed dependencies for your operating system, you can build and run:

```bash
just run
```

Local builds are shown as `Musid (Development)` and use the isolated `Rufin.Devel` application
identity. The first macOS `just run` or
`just build` automatically creates the persistent local `Rufin Development` signing identity on macOS. The first signing operation may ask for access to the certificate's private
key; **Always Allow** should keep this one-time.

On macOS, `just build` creates `.local/artifacts/Rufin.Devel.dmg` for installation and
platform behavior testing.
On Windows, `just build` creates the isolated versioned
`.local/artifacts/Rufin.Devel-*-setup.exe` installer (`-arm64-setup.exe` on Windows on Arm).

Testing, Nix, and container controls are documented in
[CONTRIBUTING.md](CONTRIBUTING.md#development-environment).
