<h1>
  <img alt="" src="resources/icons/hicolor/512x512/apps/app.rufin.rufin.png" width="40" height="40" align="absmiddle">&nbsp;Rufin
</h1>
<p>
  <a href="https://matrix.to/#/#rufin:rufin.app"><img alt="Matrix" src="https://img.shields.io/badge/matrix-%23rufin-red?logo=matrix"></a>
  <a href="https://hosted.weblate.org/projects/rufin/"><img alt="Translate Rufin on Weblate" src="https://img.shields.io/badge/translate-Weblate-2ECCAA?logo=weblate&amp;logoColor=white"></a>
  <a href="LICENSE"><img alt="License: GPL-3.0+" src="https://img.shields.io/badge/license-GPL--3.0%2B-blue.svg"></a>
</p>

Rufin is a fast, native music player for local folders, network shares and music servers, on Linux, Windows, macOS and Android. It offers deep customization for its appearance and behavior, rich library browsing and management experience with in-app lyrics/metadata/artwork searching & editing, and a careful playback engine powered by GStreamer with verifiable bit-perfect playback.

Rufin Connect syncs your devices and moves playback between them, and Rooms let you listen together and chat with friends; all of them peer-to-peer, private, secure, and without a server. Rufin can also be run headless, be controlled from CLI on desktop, automater apps on Android, or from a Web UI for all of them.

<p align="center">
  <a href="https://flathub.org/apps/app.rufin.rufin"><img height="40" align="middle" alt="Get it on Flathub" src="https://flathub.org/api/badge?svg&locale=en"></a>&nbsp;&nbsp;
  <a href="https://f-droid.org/packages/app.rufin.rufin/"><img height="60" align="middle" alt="Get it on F-Droid" src="https://f-droid.org/badge/get-it-on.png"></a>
  <a href="https://apps.obtainium.imranr.dev/redirect?r=obtainium://app/%7B%22id%22%3A%22app.rufin.rufin%22%2C%22url%22%3A%22https%3A%2F%2Fgithub.com%2Frufin-app%2Frufin%22%2C%22author%22%3A%22screwy%22%2C%22name%22%3A%22Rufin%22%7D"><img height="60" align="middle" alt="Get it on Obtainium" src="https://raw.githubusercontent.com/ImranR98/Obtainium/main/assets/graphics/badge_obtainium.png"></a>
  <br>
  <a href="https://rufin.app/about">Features</a> · <a href="https://rufin.app/docs">Documentation</a> · <a href="https://rufin.app/download">All downloads</a> · <a href="https://rufin.app/about#screenshots">Screenshots</a>
</p>

![Rufin](resources/screenshots/Rufin_full.png)

## Features

| Area | Description |
|---|---|
| [**Sources**](https://rufin.app/docs/sources) | Local folders, WebDAV / Nextcloud and SMB shares with no mount needed, Jellyfin, Emby, Plex, Navidrome and OpenSubsonic servers, and internet radio. Rufin stores most values servers don't support itself. |
| [**Playback**](https://rufin.app/docs/playback/sound) | True gapless playback, adaptive crossfade based on tempo, ReplayGain and EBU R128 normalization, graphic and parametric equalizer with AutoEQ/APO import, crossfeed, playback speed and pitch. Auto DJ keeps the queue filled with ListenBrainz recommendations. Past queues, including queues from other devices and clients are shown. Broad codec support, and CUE sheets as separate playable tracks. |
| [**Bit-perfect**](https://rufin.app/docs/playback/bit-perfect) | Hands each song to your DAC exactly as the file decodes and does its best to verify it. Rufin takes the output for itself: a sound card on Linux, exclusive mode on Windows, a Core Audio device on macOS, and USB DACs on Android with its own USB audio code. Next to the switch, it says what reaches the output for the song that's playing. |
| [**Output**](https://rufin.app/docs/playback/output) | Audio device selection, multichannel output and Dolby/DTS bitstream passthrough, casting to UPnP, Chromecast, Plex apps, your Rufin Connect devices and browsers with the web UI open. |
| [**Videos**](https://rufin.app/docs/library/videos) | Rufin has an in-app video player, and you can switch to a video from a track. Lyrics can be shown as a subtitle, including karaoke. In Android, it also supports Picture-in-Picture mode.|
| [**Library**](https://rufin.app/docs/library) | A customizable Home, Folders, Genres, Moods, History and pins; search within a route or globally, also by lyrics; playlists that mix tracks from different sources; smart playlists and recommended mixes; downloads, manual or through automatic rules. |
| [**Metadata and lyrics**](https://rufin.app/docs/library/metadata) | Tag and artwork editor with batch editing, MusicBrainz and AcoustID lookup with fingerprint calculations. Synced and word-by-word lyrics with karaoke mode, translations, romanization and a timing editor; saved to your source as embedded tags or `.lrc` files. |
| [**Rufin Connect**](https://rufin.app/docs/devices/connect) | Pairs your own devices into one profile, with no account or server. Syncs sources, playlists, favorites, ratings and listening history; continue playback where another device left off, or control what another device is playing. Connections between devices are end-to-end encrypted (also post-quantum). |
| [**Rooms**](https://rufin.app/docs/devices/rooms) | Listen together: create a room and invite people with a link. A room plays from each listener's own library, with no account or server, and carries only its queue and timing, and tries to resolve the same track per user. This is, like Connect too, fully end-to-end encrypted.|
| [**Controller**](https://rufin.app/docs/devices/web-ui) | Control playback, browse the library, manage sources and playlists from a browser or the HTTP API, and play sound and video in the browser itself. Rufin also runs headless or in a container, and `rufin` commands go to the Rufin already running. Scrobbling to Last.fm, Libre.fm, ListenBrainz and self-hosted servers; also has controls for media widgets and [Android Auto](#android). |
| [**Interface**](https://rufin.app/docs/customization/interface) | Desktop: adaptive GTK layout with extra mini player, fullscreen player with visualizer and lyrics, themes including custom ones, and a command center that lets you drive the app with keyboard on top of an customizable shortcuts including global shortcuts. Android: native Material app for phones, foldables, tablets and TVs. |

For more details and screenshots, check out [rufin.app/about](https://rufin.app/about).

## Install

**Flatpak:** [Flathub](https://flathub.org/apps/app.rufin.rufin)

**Fedora** (44 and 45)

```bash
sudo dnf copr enable screwyy/rufin
sudo dnf install rufin
```

**AUR**

```bash
yay -S rufin-bin
```

**Nix**

```bash
nix run nixpkgs#rufin
nix profile install nixpkgs#rufin
```

**Gentoo:** Rufin is available in the [karioverlay](https://git.fumo.pet/kariga/karioverlay) repository; the steps are on [rufin.app/download](https://rufin.app/download).

**Windows:** Download the .exe from [GitHub Releases](https://github.com/rufin-app/rufin/releases/latest): `-setup.exe` for x64 PCs, `-arm64-setup.exe` for Windows on Arm. Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org); see the [code signing policy](SECURITY.md#code-signing-policy).

**macOS:** You need to clear the quarantine flag once after installing.

```bash
brew install --cask screwys/tap/rufin
xattr -dr com.apple.quarantine /Applications/Rufin.app
```

<a name="android"></a>**Android:** [F-Droid](https://f-droid.org/packages/app.rufin.rufin/), or [Obtainium](https://obtainium.imranr.dev/) with `https://github.com/rufin-app/rufin`. Android 7.0 or newer is required.

Android Auto lists apps from outside the Play Store once it allows them: in the Android Auto settings, tap **Version**
ten times to turn on developer mode, then open **Developer settings** from the menu and check **Unknown sources**.

**Container:** headless Rufin with the web UI, for amd64 and arm64. Open port 1717 in a browser: the first one signs in
without the access token. The [container docs](https://rufin.app/docs/devices/web-ui#container) cover the options and a
Quadlet file.

```bash
podman run -d --name rufin --network host -v rufin:/data -v /path/to/music:/music:ro,z ghcr.io/rufin-app/rufin
```

## Nightly builds

If you want to get the latest changes first, and help the development by testing them, you can try our Nightly package. It is automatically built from `master` every day and uses a different application ID, so it is a separate app from the stable package you have.

**Android**

<p>
  <a href="https://apps.obtainium.imranr.dev/redirect?r=obtainium://app/%7B%22id%22%3A%22app.rufin.rufin.Nightly%22%2C%22url%22%3A%22https%3A%2F%2Fgithub.com%2Frufin-app%2Frufin-nightly%22%2C%22author%22%3A%22screwy%22%2C%22name%22%3A%22Rufin%20%28Nightly%29%22%7D"><img width="240" alt="Get it on Obtainium" src="https://raw.githubusercontent.com/ImranR98/Obtainium/main/assets/graphics/badge_obtainium.png"></a>
</p>

or add `https://github.com/rufin-app/rufin-nightly` in Obtainium.

**Flatpak:** It updates automatically like your other flatpaks.

```bash
flatpak install --user https://nightly.rufin.app/app.rufin.rufin.Nightly.flatpakref
```

**AUR**

```bash
yay -S rufin-nightly-bin
```

**Nix**

```bash
nix run github:rufin-app/rufin-nightly
nix profile install github:rufin-app/rufin-nightly
```

**Windows:** Download the installer from [Nightly releases](https://github.com/rufin-app/rufin-nightly/releases/latest). It updates the same way the release does.

**macOS (Apple Silicon)**

```bash
brew install --cask screwys/tap/rufin@nightly
xattr -dr com.apple.quarantine "/Applications/Rufin.Nightly.app"
```

**Container:** the `unstable` tag of the image.

```bash
podman run -d --name rufin --network host -v rufin:/data -v /path/to/music:/music:ro,z ghcr.io/rufin-app/rufin:unstable
```

## Help and development

- [Documentation](https://rufin.app/docs) and [troubleshooting](https://rufin.app/docs/getting-started/troubleshooting)
- [Matrix room](https://matrix.to/#/#rufin:rufin.app) and [discussions](https://github.com/rufin-app/rufin/discussions)
- [BUILDING.md](BUILDING.md) for building from source, and [CONTRIBUTING.md](CONTRIBUTING.md)
- [Translate Rufin on Weblate](https://hosted.weblate.org/projects/rufin/app/)

## Credits

 Built with [Rust](https://rust-lang.org/), [GStreamer](https://gstreamer.freedesktop.org/), [GTK 4](https://www.gtk.org/), [libadwaita](https://gitlab.gnome.org/GNOME/libadwaita/), and [Jetpack Compose](https://developer.android.com/compose).
 
  Rufin is greatly influenced by [Feishin](https://github.com/jeffvli/feishin), and a lot of design decisions are directly borrowed. 

Player backend design and Smart Playlists are inspired from [Strawberry](https://github.com/strawberrymusicplayer/strawberry) (fork of [Clementine](https://github.com/clementine-player/Clementine)). 

Most of the defaults for local library organization are borrowed from [Navidrome](https://github.com/navidrome/navidrome). 

Autocue values for adaptive crossfade mode are taken from [Liquidsoap](https://github.com/savonet/liquidsoap) and its contributors.  

Icon is designed by [Commenter25](https://commenter.cc) and it is licensed under CC-BY-SA-3.0.

<img alt="Translators of Rufin by language" src="https://raw.githubusercontent.com/rufin-app/rufin/credits/translators.svg">

If you would like to contribute financially, you can do so on [Github](https://github.com/sponsors/screwys) or [buymeacoffee](https://buymeacoffee.com/screwy). Rufin also wants to contribute back to anything that makes open music standards possible; currently the organization contributes to MetaBrainz $10 every month via GitHub. I would like to thank everyone who has made a donation:

<img alt="Sponsors of Rufin on GitHub and Buy Me a Coffee" src="https://raw.githubusercontent.com/rufin-app/rufin/credits/sponsors.svg">

## License

[GPL-3.0-or-later](LICENSE)

Plex and the Plex Play logo are trademarks of Plex and used under a license. Other service names and logos are trademarks of their respective owners. Rufin is not affiliated with or endorsed by any of them.
