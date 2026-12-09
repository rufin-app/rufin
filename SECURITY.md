# Security

## Security Stance

Rufin is officially supported as APK, Flatpak, Fedora RPM, nixpkgs/brew/AUR packages, and Windows/MacOS executables. Data security is taken seriously within the expectations of a music player. If you find a security or privacy issue, you can email to me@screwy.dev. You can also encrypt it with my [public key](https://screwy.dev/screwy.txt) if your mail client does not find the key automatically.

Rust dependencies are checked with cargo-deny, including advisories, license policy and source policy. Dependency updates are held for 7 days before our own Renovate bot opens them.

Release tags are signed via maintainer GPG key.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

Releases sign the Windows installer and the programs it installs: `rufin.exe`, the `rufin` command and the uninstaller. CI builds them from the signed release tag, and a maintainer approves each signing request. The libraries the installer bundles, such as GTK and GStreamer, come from MSYS2 and are not signed by Rufin. Nightly builds are not signed.

- Committers and reviewers: [screwy](https://github.com/screwys). 
- Approvers: [screwy](https://github.com/screwys)

Privacy policy: Rufin collects no [telemetry](#telemetry), and [External Requests](#external-requests) lists every service it contacts and how to turn each off.

CI caches are only used to speed up builds. PRs can restore the Rust build cache, but cache writes are limited to pushes to `master`. Nix/Cachix cache write is limited to `master` or releases, with releases verifying the signed release tag first.

## Stored Secrets

Rufin stores server tokens and service credentials on system keyring if possible, and falls back to a secrets file with owner only permissions on non-UNIX/unsupported systems or if the user deliberately picks legacy storage. Secrets file is still a reasonable choice for this app, that is the default in most clients since these are not considered as high-risk secrets. Secure storage exists as a good foundation, and useful in the case we need to store higher-value secrets in the future.

## Rufin Connect

Rufin Connect syncs a profile between your own devices and hosts listen-together rooms. Devices talk to each other directly over QUIC with TLS 1.3, preferring post-quantum key exchange, and each one is identified by its own key, kept in the default secret storage (keyring by default).

Server and scrobbling credentials belong to a profile key before they leave a device, and a sync folder only holds data encrypted to that key. Paired devices can read them, as with any synced setting.

Nearby discovery shows a device's name to Rufin devices on the same network. Pairing still needs confirmation on both devices.

The Iroh relay is off by default, and the choice syncs with the profile. A relay sees each connected device's IP address and forwards encrypted packets. Public relays carry only control messages; a custom relay also carries media.

Anyone with a room invite can join while the room is open. An invite reveals nothing about your devices, and a room shares its queue and playback position, never audio.

## External Requests

Rufin, by design, comes with external lyric, metadata and cover lookups enabled, Discord Rich Presence disabled, and Last.fm/Libre.fm/ListenBrainz scrobbling disabled as well as they need to be authorized. Covers and metadata are looked up in bulk, they also help filling empty artist IDs in your tracks while always respecting your source metadata. Lyrics are cached lazily. We have a private mode that stops all of these external requests, on top of separate toggles for each of these, and it can be enabled during onboarding as well. Private mode still reports to your music server, therefore it can not control what your plugins do, and it also can not stop metadata providers configured in your server from working. Rufin talks to these services:

### Music servers

Your configured Jellyfin, Emby, Plex, Navidrome, or OpenSubsonic server, plus configured WebDAV and Samba shares. Again, Rufin can not control your server settings that do external requests on their own. 

### Metadata

MusicBrainz (default)

Last.fm (only for scrobbling, with your own API key)

Cover Art Archive (default, cover arts only)

MusicBrainz is used for most of the metadata. Cover Art Archive is used for cover images and some metadata.

External site link settings in preferences only control whether Last.fm, MusicBrainz and server links are shown on detail pages. They do not control metadata lookup, and Last.fm links can be built from artist and album names without contacting Last.fm.

### Lyrics

LRCLIB (default)

Netease (default)

Genius (opt-in)

SimpMusic (opt-in)

Local .lrc files are read from disk and do not use the network. Server lyrics come from your configured music server.

Rufin's own external lyric lookup uses the providers above. Private mode disables Rufin external lyric lookup, while cached lyrics including previously fetched from external services still work.

### Radio

A radio station plays from its own stream address, so the station sees your connection while it plays. Stations of a Navidrome or OpenSubsonic server are read from and saved on that server. Private mode keeps both working.

The Add Station search sends the name you type to [radio-browser.info](https://radio-browser.info). Private mode turns the search off; a station can still be added by its stream address.

The stations Rufin suggests are the files in [`radio-stations/`](radio-stations): each names its stream, homepage and picture addresses. A suggested station's picture is loaded when the Radio page shows it; nothing else of a station is contacted until you play it.

While a LISTEN.moe station plays, Rufin also reads LISTEN.moe's song feed, which says when each song began to time the lyrics.

Station pictures are loaded from the address the station's file or radio-browser.info names, and kept in the artwork cache. The cover of a song a station announces is looked up by artist and title through the Metadata services above, and its lyrics through the Lyrics services. These follow the same toggles and private mode as other covers and lyrics.

### Scrobbling

Last.fm, Libre.fm and ListenBrainz are only used after authorization or configuration. Private mode disables playback reporting to these services.

### Discord Rich Presence

Discord Rich Presence is disabled by default. It may also use MusicBrainz or Cover Art Archive for cover images.

### Release notification

GitHub

Release notifications use GitHub release data. This can be disabled by private mode or a separate setting.

## Telemetry

Rufin itself does not have any way to collect telemetry. The services it talks to may have different privacy policies.

## Logs

Logs are privacy-conscious by default, you may still want to review them before sharing. They stay on-device, and are not uploaded to somewhere automatically.
