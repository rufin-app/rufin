# Headless Rufin with its browser controller. How to run it: https://rufin.app/docs/devices/web-ui#container

FROM registry.fedoraproject.org/fedora:45 AS build

RUN dnf -y --setopt='*.countme=0' --setopt=install_weak_deps=False install \
        cargo gcc gcc-c++ rust pkgconf-pkg-config gettext \
        'pkgconfig(alsa)' 'pkgconfig(glib-2.0)' 'pkgconfig(gio-2.0)' 'pkgconfig(dbus-1)' \
        'pkgconfig(gstreamer-1.0)' 'pkgconfig(gstreamer-app-1.0)' 'pkgconfig(gstreamer-audio-1.0)' \
        'pkgconfig(gstreamer-base-1.0)' 'pkgconfig(gstreamer-controller-1.0)' \
        'pkgconfig(gstreamer-pbutils-1.0)' 'pkgconfig(gstreamer-tag-1.0)' \
        'pkgconfig(gstreamer-video-1.0)' \
    && dnf clean all

WORKDIR /src
COPY . .
# Named as the other packages name theirs. The source has no .git, so the commit (git describe)
# and a Nightly's version come from the build.
ARG RUFIN_PACKAGE=Container
ARG RUFIN_COMMIT=
ARG RUFIN_VERSION=
# target/ is a cache shared between builds. The copied source is touched so it is never older
# than what the cache compiled; cargo's JSON names this build's translations folder.
RUN --mount=type=cache,target=/src/target --mount=type=cache,target=/root/.cargo/registry \
    find . -path ./target -prune -o -type f -exec touch {} + \
    && cargo build --release --locked -p rufin-controller --message-format=json-render-diagnostics \
        > /tmp/build.json \
    && install -Dm755 target/release/rufin-controller /out/rufin-controller \
    && out="$(grep -o '"out_dir":"[^"]*/localization[^"]*/out"' /tmp/build.json | head -n 1 | cut -d '"' -f 4)" \
    && test -d "$out/share/locale" \
    && mkdir -p /out/locale \
    && cp -r "$out/share/locale/." /out/locale/

FROM registry.fedoraproject.org/fedora-minimal:45

LABEL org.opencontainers.image.source="https://github.com/rufin-app/rufin" \
      org.opencontainers.image.description="Rufin, headless, with its browser controller"

# RPM Fusion for the codecs and VA-API H.264 encoding Fedora leaves out.
RUN dnf -y --setopt='*.countme=0' install \
        "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm" \
    && dnf -y --setopt='*.countme=0' --setopt=install_weak_deps=False --setopt=tsflags=nodocs \
        install --allowerasing \
            alsa-lib ca-certificates curl ffmpeg-libs glib-networking mesa-va-drivers-freeworld \
            gstreamer1-plugin-libav gstreamer1-plugin-openh264 gstreamer1-plugins-bad-free \
            gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-ugly-free \
            tzdata \
    && dnf clean all \
    && rm -rf /var/cache/dnf \
    && mkdir -p /data /music \
    && chmod 1777 /data

COPY --from=build /out/rufin-controller /usr/bin/rufin-controller
COPY --from=build /out/locale/ /usr/share/locale/

ENV XDG_MUSIC_DIR=/music \
    XDG_CONFIG_HOME=/data/config \
    XDG_DATA_HOME=/data/share \
    XDG_CACHE_HOME=/data/cache \
    XDG_STATE_HOME=/data/state \
    RUFIN_SECRET_STORAGE=file
VOLUME /data /music
EXPOSE 1717
# The sign-in page needs no token.
HEALTHCHECK --interval=30s --timeout=5s CMD curl -fsS -o /dev/null http://127.0.0.1:1717/ || exit 1
ENTRYPOINT ["/usr/bin/rufin-controller", "--listen", "0.0.0.0:1717"]
