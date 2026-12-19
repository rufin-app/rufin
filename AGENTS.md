# Musid

Musid is [Rufin](https://github.com/rufin-app/rufin) with a streaming source of its own. Everything
below the next section describes the code both share and names it as its upstream does, Rufin;
the app shows itself as Musid.

Rufin plays local files, WebDAV and SMB shares, Jellyfin, Emby, Plex and Subsonic servers, and
internet radio. Its clients are GTK (`crates/ui`) and Android (`crates/rufin-android`,
`android/`). Headless (`crates/rufin-controller`) is a build that runs the same runtime without
a UI, and the browser controller (`crates/web`, `web/`) controls a running Rufin on any of them.
Rufin Connect syncs paired devices and runs listen-together rooms.

## What Musid adds

- `crates/sources/src/musid.rs` is the aggregated streaming source over the
  [`musid-dli`](https://crates.io/crates/musid-dli) crate: NetEase Cloud Music, QQ Music, KuGou,
  KuWo, Migu, Bilibili, Jamendo, YouTube Music and more behind one source, with search, daily
  charts, the playlist square, QR and cookie sign-in and share-link import.
  `crates/sources/src/musid_lx.rs` runs LX Music custom sources: the user's JavaScript scripts,
  each in its own `node --permission` process (Node 20 spells the flag
  `--experimental-permission`; the runtime probes both), resolving streams and lyrics a service
  locks. A script is asked for by URL only over http(s); from the web controller the host must
  also be off this machine and its local network.
- Its pages are `crates/ui/src/library/musid_discover.rs` (charts and the playlist square) and
  `crates/ui/src/preferences/preferences/source/login/musid.rs`; its routes are the `musid`
  routes of `crates/web/src/source.rs` with `web/sources.js`.
- `SourceKind::Musid` is a variant upstream has no knowledge of: every `match` on `SourceKind`
  or `Implementation` that arrives from upstream needs its arm before it compiles.
- A stream carries the request headers its endpoint wants (`ResolvedStream::headers()`), and a
  CDNs refuses the request without them. Every path that opens a stream URI sends them: the
  playback pipeline's `source-setup`, `audio-processing` (decode, transcode, video frames),
  downloads and the cast relay.
- KuGou, QQ Music, Migu and Jamendo read what a stream needs from `Track.extra`, which the
  catalog does not keep. The `TrackStore` sidecar (`<cache>/musid/tracks.json`) does, fed on
  every search, chart and playlist admission, and a track that never went through it resolves
  through another service or not at all.
- The app is Musid wherever a user reads its name: `app-identity`'s display names, the
  translatable strings of the `.ui` files and their msgids, the catalogs. What has to stay for
  compatibility with what is installed does stay: the app id `app.rufin.rufin`, the `rufin`
  binary, the `Rufin.Devel` bundle, the gettext domain.
- Updates follow the `musid-vX.Y.Z` releases of `emoeem/musid` and are announced, never installed
  in place.

[UPSTREAM.md](UPSTREAM.md) says how upstream `master` is merged in and where it conflicts.

## Internals

Rufin takes a pragmatic approach to the guarantees it wants, and moves between high-level and low-level layers to get them.

- Playback behaves the same on every client. GTK, Android and headless run one core and one GStreamer engine (`crates/playback-gstreamer`), so a format, a transition or a fix reaches all of them. Android's Media3 is only the media session in front of that engine, and the browser controller plays nothing.
- Clients show the same thing, apart from what each platform's conventions ask for. What they
  share (defaults, orders, fields, rows, menu entries) is decided in `rufin-core`, with text
  several clients show in `settings/presentation.rs`, and the browser controller follows GTK's
  design.
- What plays is checked as audio, not as state. The engine's tests play into an appsink and compare the rendered samples across track boundaries, seeks and repeats.
- Bit-perfect means the samples arrive unchanged. Rufin holds the output for itself
  (`playback-gstreamer/src/direct.rs`), claims only what it can establish on that system, and
  gives the device back after a pause, when it is turned off and when Rufin quits. Each system
  offers that differently: ALSA with the desktop's device reservation, WASAPI exclusive mode,
  Core Audio hog mode. Android offers no app an output of its own and its mixer resamples, so
  there Rufin drives USB DACs with its own USB audio code (`playback-gstreamer/src/android/`).
- A receiver gets Dolby and DTS as the file holds them, packed by Rufin's own IEC 61937 framer
  (`audio-processing/src/iec61937.rs`) into the PCM samples an output carries.
- DSD reaches a held output undecoded: as DSD itself where the device offers that (ALSA), else
  packed into PCM samples as DoP (`audio-processing/src/dop.rs`) once the output's user says the
  DAC reads it. Where neither holds it is decoded, and never called bit-perfect.
- A large library works like a small one: a list, a search or a rescan costs by what it shows
  or changes, not by how much is stored.
- A library, and what its owner did in it, survives every update. The Store (`crates/library`)
  is upgraded in place, one step per schema version: a change to `STORE_SCHEMA` or to what is
  stored raises `STORE_VERSION` once per pull request and adds its step in
  `migration/steps.rs`. Later changes in that pull request edit the same step; when your
  development Store already opened at the raised version, `scripts/convert-devel-store.py` (with
  the development app closed) brings it to the new schema.
- Paired devices keep syncing across releases. Connect sends records as JSON
  (`rufin-core/src/connect/records.rs`) to peers that may run an older Rufin: a new field gets
  `#[serde(default)]`, and an existing one keeps its name and meaning.
- Every package plays the same things. A non-Rust dependency goes to every
  package under `packaging/` and Android (GitHub and F-Droid).

## Where a change goes

Each crate's `lib.rs` says what it owns.

`crates/web/src/help.json`, served at `GET /api`, is the nearest thing to a list of what Rufin
can do: every HTTP route in plain words, with its choices and limits. Read it before
saying Rufin lacks something or works a certain way. A test (`crates/web/tests/help.rs`) keeps
the entries and the routes in step; what an entry says is yours to keep true, so a change to
what a route does updates its entry in the same pull request.

- `rufin-core`: the runtime and its operations. Settings in `settings/`, row menus as data in
  `menu.rs`, pages in `route.rs`, `view.rs` and `shown.rs`, the queue and playback decisions in
  `playback/`, Connect in `connect/`, rooms in `room*`.
- Playback: `rufin-core/src/playback` decides, `playback` is the contract (commands and
  events), `playback-gstreamer` and `playback-cast` carry it out, `audio-processing` sets up
  and analyses streams.
- Library and data: `library` (the Store), `sources` (files, shares and servers), `artwork`,
  `lyrics`, `metadata-lookup`, `names`, `secrets`.
- Clients and hosts: `ui` (GTK), `rufin-android` (UniFFI exports to Kotlin in `android/app`),
  `rufin-controller` (headless), `web` with `web/` (browser controller and HTTP API; every
  route is in `crates/web/src/help.json`), `desktop-integration`.
- Tooling: `xtask` behind the `just` recipes; `localization` for translation. Translators own
  `locales/*.po`.

## Check it in the app

A change to behavior is done when you have seen it work in the running app; unit tests alone
are not enough. `scripts/check.py` builds Rufin and runs it on its own D-Bus and its own copy of
your development profile (library, settings, signed-in sources), silently and sending nothing
out, so it never reaches the desktop, a Rufin already running or your accounts.
`scripts/check.py --help` lists every command.

- Behavior and playback: `scripts/check.py start --headless`, then `scripts/check.py rufin ...`
  is the `rufin` command against that run (`rufin --help` lists it; it works on a GTK run as
  well): `rufin FILE...` plays files and `rufin status` reads playback. `scripts/check.py api
  METHOD PATH [JSON]` calls any route: `GET /api` lists them, `POST /api/sources/local` adds a
  folder, `wait-scan` waits for its scan and `POST /api/queue` queues tracks. A `playing` state
  is not proof: check the position, track boundaries, seeks and errors the change can affect.
- Browser controller: open the address `start --headless` prints; it is already signed in.
- GTK: `scripts/check.py start`, then `tree`, `click`, `type`, `key` and `shot`; `--web` also
  serves its browser controller.
- Android: `scripts/emu.py install` builds Rufin and opens it on an emulator without a window,
  then `tree`, `tap`, `type`, `key`, `shot` and `log`. `scripts/emu.py controller` lets
  `scripts/check.py --run emulator api ...` drive it. Sometimes you can produce weird behavior on emulator that is not possible on real devices, since emulator is slow, and you drive it fast; so a delay/crash might not represent a real issue.
- Bit-perfect output: `scripts/loopback-capture.py FILE` compares what a run plays to the kernel's
  loopback card with the file.

## Contributions

Correcting or rewriting the code that owns a behavior is welcome within a limit; a
larger rewrite is agreed in an conversation first.

Run `just generate`, include what it changes, then `just lint`. The motivation must come from a human; [Pull Requests](CONTRIBUTING.md#pull-requests) has the rest.

Autonomous agents should not create issues or converse on the behalf of the user.
