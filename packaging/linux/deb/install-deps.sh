#!/usr/bin/env bash
# Inside the Debian/Ubuntu build container: the packages that build Musid and that
# dpkg-shlibdeps reads the library dependencies from.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
  build-essential \
  ca-certificates \
  cmake \
  curl \
  gettext \
  git \
  libadwaita-1-dev \
  libasound2-dev \
  libgstreamer-plugins-bad1.0-dev \
  libgstreamer-plugins-base1.0-dev \
  libgstreamer1.0-dev \
  libgtk-4-dev \
  ninja-build \
  pkg-config \
  gstreamer1.0-libav \
  gstreamer1.0-pipewire \
  gstreamer1.0-plugins-bad \
  gstreamer1.0-plugins-base \
  gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-ugly \
  hicolor-icon-theme
rm -rf /var/lib/apt/lists/*
