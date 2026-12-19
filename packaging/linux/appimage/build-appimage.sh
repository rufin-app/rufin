#!/usr/bin/env bash
# Inside the Fedora build container, after container-build.sh: bundle the staged tree into an
# AppImage. It carries every library and GStreamer plugin Musid needs, except the C library,
# the graphics drivers and the audio server, which come from the system it runs on.
#
# Usage: build-appimage.sh STAGING_DIR VERSION OUTPUT_FILE APPIMAGETOOL
set -euo pipefail

staging=$1
version=$2
output=$3
tool=$4
appdir="$(dirname "$output")/Musid.AppDir"
app_id=app.rufin.rufin
# Where install-deps.sh put the gdk-pixbuf built for the image, with /usr as its prefix.
own_gdk_pixbuf=/opt/gdk-pixbuf/root/usr

rm -rf "$appdir"
mkdir -p "$appdir"
cp -a "$staging/usr" "$appdir/usr"

declare -A copied=()
# The running system provides the C library; its version is what the AppImage requires.
system_library='^/usr/lib(64)?/(ld-linux[^/]*|libc\.so\.6|libm\.so\.6|libdl\.so\.2|libpthread\.so\.0|librt\.so\.1|libresolv\.so\.2|libutil\.so\.1)$'

# Copies a program or library, and behind it every library it needs, each under its own
# system path.
copy_with_libraries() {
  local pending=("$1")
  while (( ${#pending[@]} )); do
    local file=${pending[0]}
    pending=("${pending[@]:1}")
    [[ -e $file ]] || continue
    # /lib64 is a link to /usr/lib64; each library is filed under the directory's real path.
    local directory real
    directory=$(readlink -f "$(dirname "$file")") || continue
    file="$directory/$(basename "$file")"
    [[ ${copied[$file]:-} ]] && continue
    copied[$file]=1
    real=$(readlink -f "$file") || continue
    [[ -e $real ]] || continue
    [[ $real =~ $system_library ]] && continue
    mkdir -p "$appdir$directory"
    cp -a "$file" "$appdir$file"
    [[ $file == "$real" ]] || pending+=("$real")
    while read -r needed; do
      pending+=("$needed")
    done < <(ldd "$real" 2>/dev/null | awk '/=> \//{print $3} /^[[:space:]]*\/(usr\/)?lib/{print $1}')
  done
}

# The libraries Musid itself links, read before anything is filed under usr/lib64.
while read -r needed; do
  copy_with_libraries "$needed"
done < <(ldd "$appdir/usr/bin/rufin" | awk '/=> \//{print $3} /^[[:space:]]*\/(usr\/)?lib/{print $1}')

# Every plugin Musid names, the codecs FFmpeg decodes with, and the audio sinks that reach
# the system's sound server.
plugins=(
  coreelements playback typefindfunctions libav
  app audiobuffersplit audioconvert audioresample audiofx audiorate bs2b equalizer insertbin level volume
  lame debugutilsbad chromaprint
  soup hls dash smoothstreaming mpegtsdemux rtp rtpmanager rtsp srtp udp tcp
  aiff alaw apetag asf audioparsers autodetect fdkaac flac gme id3demux
  isomp4 matroska mpg123 musepack mulaw ogg openmpt opus opusparse
  pbtypes replaygain speex vorbis wavpack wavparse vpx
  jpeg pango subparse videoconvertscale videoparsersbad
  alsa pulseaudio pipewire opengl
)
missing=()
for plugin in "${plugins[@]}"; do
  file=$(gst-inspect-1.0 --gst-debug-no-color --plugin "$plugin" | awk '$1 == "Filename" {print $2}')
  if [[ -z $file || $file == "(null)" || ! -e $file ]]; then
    missing+=("$plugin")
    continue
  fi
  copy_with_libraries "$file"
done
# An image without a plugin plays some formats and not others; better no image than that.
(( ${#missing[@]} == 0 )) || { echo "GStreamer plugins not installed: ${missing[*]}" >&2; exit 1; }

# The helper that reads the plugins, and the GIO modules that reach the settings daemon.
[[ -e /usr/libexec/gstreamer-1.0/gst-plugin-scanner ]] && copy_with_libraries /usr/libexec/gstreamer-1.0/gst-plugin-scanner
for module in /usr/lib64/gio/modules/*.so; do
  copy_with_libraries "$module"
done

# The distribution's gdk-pixbuf decodes every image in helper processes that live outside
# any bundle. The one built for this image keeps its loaders inside the library, so GTK's
# icons do not depend on what the running system has installed.
rm -f "$appdir"/usr/lib64/libgdk_pixbuf-2.0.so.0*
cp -a "$own_gdk_pixbuf"/lib64/libgdk_pixbuf-2.0.so.0* "$appdir/usr/lib64/"
while read -r needed; do
  copy_with_libraries "$needed"
done < <(ldd "$own_gdk_pixbuf/lib64/libgdk_pixbuf-2.0.so.0" | awk '/=> \//{print $3}')
# Nothing here loads an image loader module, so the system's module list is never read.
mkdir -p "$appdir/usr/lib64/gdk-pixbuf-2.0/2.10.0"
printf '# Musid carries its image loaders inside gdk-pixbuf.\n' > "$appdir/usr/lib64/gdk-pixbuf-2.0/2.10.0/loaders.cache"

# Each bundled program and library finds the others through its own rpath, so the AppImage
# never puts its libraries in the way of other programs Musid starts.
libraries="$appdir/usr/lib64"
while IFS= read -r -d '' elf; do
  relative=$(realpath --relative-to="$(dirname "$elf")" "$libraries")
  patchelf --force-rpath --set-rpath "\$ORIGIN/$relative" "$elf" 2>/dev/null || true
done < <(find -L "$appdir/usr" -type f \( -name '*.so' -o -name '*.so.*' -o -path '*/bin/*' -o -path '*/libexec/*' \) -print0)
strip --strip-unneeded "$appdir/usr/bin/rufin"

# The settings schemas GTK and the desktop name, the fallback icon theme, and the icon cache.
schemas="$appdir/usr/share/glib-2.0/schemas"
mkdir -p "$schemas" "$appdir/usr/share/icons"
cp /usr/share/glib-2.0/schemas/*.xml "$schemas/"
glib-compile-schemas --targetdir="$schemas" "$schemas"
cp -a /usr/share/icons/Adwaita "$appdir/usr/share/icons/"
cp -a /usr/share/icons/hicolor/. "$appdir/usr/share/icons/hicolor/"

mv "$appdir/usr/share/applications/$app_id.desktop" "$appdir/$app_id.desktop"
cp "$staging/usr/share/icons/hicolor/512x512/apps/$app_id.png" "$appdir/$app_id.png"
ln -sf "$app_id.png" "$appdir/.DirIcon"
cat > "$appdir/AppRun" <<'EOF'
#!/bin/sh
# Everything Musid needs is in this image; the image's paths change each time it is mounted.
here=$(readlink -f "$(dirname "$0")")
export APPDIR="$here"
export PATH="$here/usr/bin:$PATH"
export GST_PLUGIN_SYSTEM_PATH="$here/usr/lib64/gstreamer-1.0"
export GST_PLUGIN_SCANNER="$here/usr/libexec/gstreamer-1.0/gst-plugin-scanner"
export GDK_PIXBUF_MODULE_FILE="$here/usr/lib64/gdk-pixbuf-2.0/2.10.0/loaders.cache"
export GSETTINGS_SCHEMA_DIR="$here/usr/share/glib-2.0/schemas"
export GIO_MODULE_DIR="$here/usr/lib64/gio/modules"
export XDG_DATA_DIRS="$here/usr/share:/usr/local/share:/usr/share${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}"
export GTK_FALLBACK_ICON_THEME=Adwaita

exec "$here/usr/bin/rufin" "$@"
EOF
chmod +x "$appdir/AppRun"

APPIMAGE_EXTRACT_AND_RUN=1 ARCH=x86_64 "$tool" --no-appstream "$appdir" "$output"
