#!/usr/bin/env bash
# Inside the Fedora build container: the packages that build Musid, and the runtime pieces
# the AppImage bundles: the GStreamer plugins, the icon themes and the settings schemas.
set -euo pipefail

dnf -y install \
  gcc \
  gcc-c++ \
  cmake \
  ninja-build \
  pkgconf-pkg-config \
  gettext \
  git \
  curl \
  tar \
  gzip \
  xz \
  zstd \
  perl \
  patchelf \
  file \
  alsa-lib-devel \
  gtk4-devel \
  libadwaita-devel \
  gstreamer1-devel \
  gstreamer1-plugins-base-devel \
  gstreamer1-plugins-bad-free-devel \
  gstreamer1 \
  gstreamer1-plugins-base \
  gstreamer1-plugins-good \
  gstreamer1-plugins-bad-free \
  gstreamer1-plugins-bad-free-extras \
  gstreamer1-plugins-ugly-free \
  gstreamer1-plugin-libav \
  pipewire-gstreamer \
  adwaita-icon-theme \
  hicolor-icon-theme \
  gsettings-desktop-schemas \
  glib2-devel \
  dconf \
  meson \
  libpng-devel \
  libjpeg-turbo-devel
dnf -y clean all

# The distribution's gdk-pixbuf 2.44 decodes every image in helper processes stored outside
# any bundle, so an AppImage carrying it shows no icons on a system that lacks them. GDK-pixbuf
# 2.42 keeps its loaders inside the library. It is built with /usr as its prefix and installed
# apart, under /opt/gdk-pixbuf/root, where build-appimage.sh takes it into the image.
gdk_pixbuf_version=2.42.12
mkdir -p /opt/gdk-pixbuf && cd /opt/gdk-pixbuf
curl -fsSL --retry 3 -O "https://download.gnome.org/sources/gdk-pixbuf/2.42/gdk-pixbuf-$gdk_pixbuf_version.tar.xz"
echo "b9505b3445b9a7e48ced34760c3bcb73e966df3ac94c95a148cb669ab748e3c7  gdk-pixbuf-$gdk_pixbuf_version.tar.xz" | sha256sum --check
tar -xf "gdk-pixbuf-$gdk_pixbuf_version.tar.xz"
meson setup build "gdk-pixbuf-$gdk_pixbuf_version" \
  --prefix=/usr \
  --libdir=lib64 \
  --buildtype=release \
  -Dintrospection=disabled \
  -Dgtk_doc=false \
  -Ddocs=false \
  -Dman=false \
  -Dtests=false \
  -Dinstalled_tests=false \
  -Dgio_sniffing=false \
  -Drelocatable=true \
  -Dbuiltin_loaders=all \
  -Dothers=disabled \
  -Dtiff=disabled
meson compile -C build
DESTDIR=/opt/gdk-pixbuf/root meson install -C build --no-rebuild
ls -la /opt/gdk-pixbuf/root/usr/lib64/
