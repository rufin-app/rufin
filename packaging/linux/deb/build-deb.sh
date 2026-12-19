#!/usr/bin/env bash
# Inside the Debian/Ubuntu build container, after container-build.sh: pack the staged tree
# as the musid package. dpkg-shlibdeps names the libraries the executable links, so the
# package installs wherever its libraries are at least as new as the ones it was built with.
#
# Usage: build-deb.sh SOURCE_DIR STAGING_DIR VERSION ARCHITECTURE OUTPUT_DIR
set -euo pipefail

source_dir=$1
staging=$2
version=$3
architecture=$4
output=$5
package=musid
revision=1

cd "$source_dir"
rm -rf debian
mkdir -p "debian/$package" "$output"
cp -a "$staging/usr" "debian/$package/usr"

# What Debian asks of every package's documentation.
install -d "debian/$package/usr/share/doc/$package"
cat > "debian/$package/usr/share/doc/$package/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: musid
Source: https://github.com/emoeem/musid

Files: *
Copyright: 2026 emoeem
Copyright: 2026 screwy and Rufin contributors
License: GPL-3.0-or-later
 Musid is free software: you can redistribute it and/or modify it under the terms of the
 GNU General Public License as published by the Free Software Foundation, either version 3
 of the License, or (at your option) any later version. It is provided without any warranty.
 The full license is in /usr/share/common-licenses/GPL-3.
EOF
cat > "debian/$package/usr/share/doc/$package/changelog.Debian" <<EOF
$package ($version-$revision) unstable; urgency=medium

  * First Musid package.

 -- emoeem <emoeem@users.noreply.github.com>  $(date -R)
EOF
gzip -9n "debian/$package/usr/share/doc/$package/changelog.Debian"

cat > debian/control <<EOF
Source: musid
Section: sound
Priority: optional
Maintainer: emoeem <emoeem@users.noreply.github.com>
Standards-Version: 4.7.0
Rules-Requires-Root: no

Package: $package
Version: $version-$revision
Section: sound
Priority: optional
Maintainer: emoeem <emoeem@users.noreply.github.com>
Architecture: $architecture
Installed-Size: $(du -sk "debian/$package" | cut -f1)
Depends: \${shlibs:Depends}, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, gstreamer1.0-plugins-ugly, gstreamer1.0-libav, gstreamer1.0-gl, hicolor-icon-theme
Recommends: gstreamer1.0-pipewire | gstreamer1.0-pulseaudio
Description: Multi-source streaming and local music player
 Musid plays NetEase Cloud Music, QQ Music, KuGou, KuWo, Migu, Bilibili,
 Jamendo and YouTube Music next to your own music, on your computer or on a
 Jellyfin, Navidrome, Plex or Emby server. It brings daily charts, a playlist
 square and LX Music custom sources. Musid is built on Rufin.
EOF

# dpkg-shlibdeps names what the executable links. It stops the build when a library has no
# dependency information, instead of shipping a package that installs and then fails to start.
dpkg-shlibdeps -O "debian/$package/usr/bin/rufin" > "$output/shlibs"
linked=$(sed -n 's/^shlibs:Depends=//p' "$output/shlibs")
[ -n "$linked" ] || { echo "dpkg-shlibdeps named no libraries" >&2; exit 1; }
sed -i "s/^Depends: \${shlibs:Depends}, /Depends: $linked, /" debian/control
grep '^Depends:' debian/control

# The package itself carries only its own stanza, not the source package's above it.
install -d "debian/$package/DEBIAN"
sed -n '/^Package: /,$p' debian/control > "debian/$package/DEBIAN/control"
chmod 755 "debian/$package/DEBIAN"
chmod 644 "debian/$package/DEBIAN/control"
dpkg-deb --root-owner-group -Zxz --build "debian/$package" "$output/musid_${version}-${revision}_${architecture}.deb"
