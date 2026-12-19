#!/usr/bin/env bash
# Inside an archlinux:base-devel container: build the musid package from the release source
# with makepkg, the way a user's computer would build it.
#
# Usage: build-arch.sh SOURCE_DIR PKGBUILD_TEMPLATE VERSION SOURCE_SHA256 OUTPUT_DIR
set -euo pipefail

source_dir=$1
template=$2
version=$3
sha256=$4
output=$5

pacman -Syu --noconfirm --needed --noprogressbar \
  rust \
  cmake \
  ninja \
  gettext \
  pkgconf \
  git \
  gtk4 \
  libadwaita \
  gstreamer \
  gst-plugins-base-libs \
  gst-plugins-base \
  gst-plugins-good \
  gst-plugins-bad \
  gst-plugins-ugly \
  gst-libav \
  alsa-lib \
  hicolor-icon-theme

work=/tmp/musid-pkgbuild
rm -rf "$work"
mkdir -p "$work" "$output"
sed -e "s/@PKGVER@/$version/g" -e "s/@SOURCE_SHA256@/$sha256/g" "$source_dir/$template" > "$work/PKGBUILD"

# makepkg refuses to run as root.
useradd -m builder
chown -R builder "$work"
su builder -c "cd '$work' && makepkg -f --noconfirm"
chown -R root "$work"
cp "$work"/musid-*.pkg.tar.zst "$output/"
