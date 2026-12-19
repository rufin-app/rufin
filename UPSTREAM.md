# Upstream relationship

This repository is a **fork** of [rufin-app/rufin](https://github.com/rufin-app/rufin) (GPL-3.0+)
that adds [musid-dli](https://crates.io/crates/musid-dli) as a streaming source and shows itself
as Musid.

## Baseline

| | |
|---|---|
| Upstream | `https://github.com/rufin-app/rufin` |
| Forked from commit | `55d944fe` ("Merge pull request #1866 from weblate/weblate-rufin-app", 2026-12-07) |
| Last merged | `origin/master` at `7a9c1a9ee` ("playback: keep a held Dolby or DTS output going into the same bursts (#2185)", 2026-12-19), the commit release `v0.22.0` was cut after |
| What that merge brought | 490 commits (235 pull requests, 84 of them translations): +124265 / -33360 lines over 842 files |

## Why a fork instead of tracking upstream

Measured at fork time, on the files this fork changes:

| file | upstream commits (90 days) |
|---|---|
| `crates/rufin-core/src/source/mod.rs` | 124 |
| `crates/sources/src/source.rs` | 89 |
| `crates/rufin-core/src/settings/layout.rs` | 34 |
| `crates/sources/src/lib.rs` | 33 |
| `crates/playback-gstreamer/src/pipeline.rs` | 29 |
| `crates/rufin-core/src/runtime/source.rs` | 25 |
| `crates/sources/src/config.rs` | 20 |
| `crates/rufin-core/src/settings/sidebar.rs` | 17 |

Adding `SourceKind::Musid` also forces a branch on every `Implementation` match in
`crates/sources/src/source.rs`. Upstream has no third-party source plugin mechanism:
`crates/sources/src/lib.rs` hardcodes its submodules and `SourceKind` is a closed enum, so "make
it an upstream-acceptable plugin" is not an option.

## How upstream is taken in

Upstream `master` is **merged whole**, on a branch of its own, and the merge is resolved by hand.

Until 2026-12-19 this file asked for the opposite: upstream as a cherry-pick source only, limited
to `crates/playback-gstreamer/`, `crates/audio-processing/` and `crates/library/src/catalog/`.
That was measured and dropped. The commits it meant to take (bit-perfect playback #1917 and the
28 playback pull requests after it) change 20488 lines in those three paths, and they do not
compile on their own: #1917 alone touches 112 files, among them the `playback` trait crate, the
`library` schema and its migrations, `rufin-core`'s playback state and settings, and every client.
A path-limited copy has no closure that builds, while the whole merge conflicted in 47 files, all
but a handful of them the same few kinds every time.

## Where a merge conflicts, and how it is resolved

- **The product's name.** `README.md`, `CMakeLists.txt`, `cmake/`, the build workflows, the issue
  templates, the metainfo file, `app-identity`, `windows-updater`, `about.rs` and
  `release_update.rs`. Take upstream's structure and name the product Musid again. What is
  installed keeps its identifiers: the app id `app.rufin.rufin`, the `rufin` binary, the
  `Rufin.Devel` bundle and project name, and the gettext domain. The update check and the Windows
  updater follow `emoeem/musid` and its `musid-vX.Y.Z` tags.
- **`crates/sources/src/source.rs`.** `SourceKind::Musid` adds an arm to each `Implementation`
  match; a new match from upstream gets its arm before it compiles.
- **`crates/playback-gstreamer/src/pipeline.rs`.** The stream headers: `source_headers`,
  `apply_source_headers`, and the parameter they add to `queue_stream`,
  `queue_following_stream` and the `about-to-finish` closure. Keep the fork's side and re-apply
  upstream's around it.
- **`Cargo.lock`, `packaging/linux/Cargo.lock`.** Take upstream's and let Cargo resolve them again
  (`cargo metadata --format-version 1 > /dev/null` in each workspace).
- **`locales/*.po`.** Never merged by hand. First `python3 scripts/brand-builder-strings.py
  --ui-only`, which names the product Musid in the translatable strings of the `.ui` files
  upstream brought; then regenerate the template
  (`cargo run -p xtask -- generate i18n-template`); then run
  `scripts/merge_catalogs.py . <forked-from> <fork-head> origin/master`, which builds each
  catalog entry by entry from the fork's, upstream's and the base's. A message is looked up
  under both spellings of the product's name, because the fork's builder strings say Musid where
  upstream's say Rufin.
- **Release pipeline.** `macos-build.yml` keeps the Intel leg upstream dropped (#2137): the
  `musid-v0.1.0` release shipped `Musid-macos-x86_64.dmg`, and `macos-15-intel` is still a
  runner. `musid-release.yml` is the fork's own; upstream's `release.yml` and `nightly.yml` do not
  run here, since they trigger on `v*` tags and on a schedule forks do not start.

## What every change must keep

1. A stream's request headers (`ResolvedStream::headers()`) reach the HTTP source on every path
   that opens a stream: the playback pipeline's `source-setup`, `audio-processing` (decode,
   transcode, video frames), `downloads/track_download.rs` and `playback-cast/src/relay.rs`. The
   CDNs of several services refuse a request without them.
2. `Track.extra` (the stream address, lyrics and hashes that KuGou, QQ Music, Migu and Jamendo
   read) is kept by the `TrackStore` sidecar (`<cache>/musid/tracks.json`), fed on every search,
   chart and playlist admission.
3. The update check follows Musid's releases and never installs in place.

## Procedure

```sh
git fetch origin
git worktree add -b sync/upstream-<version> ../rufin-sync <development branch>
git -C ../rufin-sync merge origin/master           # resolve as above
git -C ../rufin-sync checkout --theirs -- locales/ # until the catalogs are rebuilt
python3 scripts/brand-builder-strings.py --ui-only
cargo run --locked -p xtask -- generate i18n-template
python3 scripts/merge_catalogs.py . <forked-from> <fork-head> origin/master $(ls locales/*.po | xargs -n1 basename | sed 's/\.po$//')
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```
