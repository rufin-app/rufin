%global debug_package %{nil}
%global rustflags_debuginfo 0
Name:           musid
Version:        0.1.0
Release:        1%{?dist}
Summary:        Multi-source streaming and local music player built on Rufin

License:        GPL-3.0-or-later AND Apache-2.0 AND BSD-3-Clause AND CC0-1.0 AND CDLA-Permissive-2.0 AND ISC AND MIT AND MPL-2.0 AND NAIST-2003 AND Unicode-3.0 AND Unlicense AND Zlib
URL:            https://github.com/emoeem/musid
Source0:        Rufin-%{version}.tar.xz
Source1:        Rufin-%{version}-vendor.tar.xz

ExclusiveArch:  x86_64 aarch64

BuildRequires:  appstream
BuildRequires:  cargo-rpm-macros
BuildRequires:  cmake
BuildRequires:  desktop-file-utils
BuildRequires:  gettext
BuildRequires:  ninja-build
BuildRequires:  perl-interpreter
BuildRequires:  pkgconfig(alsa)
BuildRequires:  pkgconfig(gdk-pixbuf-2.0)
BuildRequires:  pkgconfig(glib-2.0)
BuildRequires:  pkgconfig(gstreamer-1.0)
BuildRequires:  pkgconfig(gstreamer-allocators-1.0)
BuildRequires:  pkgconfig(gstreamer-app-1.0)
BuildRequires:  pkgconfig(gstreamer-audio-1.0)
BuildRequires:  pkgconfig(gstreamer-gl-1.0)
BuildRequires:  pkgconfig(gstreamer-gl-egl-1.0)
BuildRequires:  pkgconfig(gstreamer-gl-wayland-1.0)
BuildRequires:  pkgconfig(gstreamer-pbutils-1.0)
BuildRequires:  pkgconfig(gstreamer-video-1.0)
BuildRequires:  pkgconfig(gtk4)
BuildRequires:  pkgconfig(libadwaita-1) >= 1.9
BuildRequires:  rust >= 1.96.0

Requires:       gstreamer1
Requires:       gstreamer1-plugin-libav
Requires:       gstreamer1-plugins-bad-free
Requires:       gstreamer1-plugins-bad-free-extras
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
Requires:       gstreamer1-plugins-ugly-free
Requires:       hicolor-icon-theme

%description
Musid plays NetEase Cloud Music, QQ Music, KuGou, KuWo, Migu, Bilibili, Jamendo
and YouTube Music next to your own music, on your computer or on a Jellyfin,
Navidrome/OpenSubsonic, Plex or Emby server; local folders, WebDAV including a
direct Nextcloud browser login path, Samba and NAS shares. It brings daily
charts, a playlist square and LX Music custom sources. Musid is built on Rufin.

%prep
%autosetup -n Rufin-%{version} -a1
%cargo_prep -v cargo-vendor
cat cargo-vendor/git-sources.toml >> .cargo/config.toml

%build
# aws-lc-sys omits CFLAGS from one compiler probe, so pair Fedora's hardened
# linker flags with the PIE compile flag that probe still needs.
LDFLAGS="%{build_ldflags} -fPIE" \
  %cmake -G Ninja \
    -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_INSTALL_PREFIX=/usr \
    -DRUFIN_BUILD_IDENTITY=stable \
    -DRUFIN_PACKAGE=RPM \
    -DRUFIN_CARGO_FROZEN=ON \
    -DRUFIN_CARGO_PROFILE=rpm
LDFLAGS="%{build_ldflags} -fPIE" %cmake_build --target rufin
CARGO_HOME=.cargo RUSTC_BOOTSTRAP=1 cargo tree \
  -Zavoid-dev-deps \
  --package rufin \
  --offline \
  --edges=no-build,no-dev,no-proc-macro \
  --target=all \
  --prefix=none \
  --format='{l}: {p}' > LICENSE.dependencies
%cargo_vendor_manifest

%install
DESTDIR=%{buildroot} %cmake_install
# The executable keeps the name it always had; Musid is reachable under its own name too.
ln -s rufin "%{buildroot}%{_bindir}/musid"

%find_lang rufin
find "%{buildroot}%{_datadir}/icons/hicolor" -type f -print \
  | sed "s#^%{buildroot}##" \
  | LC_ALL=C sort >> rufin.lang

%check
desktop-file-validate resources/app.rufin.rufin.desktop
appstreamcli validate --no-net resources/app.rufin.rufin.metainfo.xml

%files -f rufin.lang
%license LICENSE
%license LICENSE.dependencies
%license cargo-vendor.txt
%doc README.md
%{_bindir}/rufin
%{_bindir}/musid
%{_datadir}/applications/app.rufin.rufin.desktop
%{_metainfodir}/app.rufin.rufin.metainfo.xml

%changelog
* Fri Dec 19 2026 emoeem <emoeem@users.noreply.github.com> - 0.1.0-1
- First Musid package

* Fri Jul 17 2026 screwy <me@screwy.dev> - 0.9.0-1
- Initial RPM package
