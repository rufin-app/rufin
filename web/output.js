// Where the controlled Rufin plays: the output picker, as GTK's Casting popover, and this page as
// an output. Chosen, the page plays the engine's stream through Media Source, mirrors its pauses,
// skips what is buffered past a seek, and reports how far behind it plays.
import { $, appLayout, el, icon, openPopup, run, setVideoRatio, tr } from "./ui.js";
import { api, browserHeaders } from "./connection.js";
import { listRenderers, openDialog } from "./renderers.js";

const MediaSourceKind = window.ManagedMediaSource || window.MediaSource;
// What the page asks the stream in, best first, with the types Media Source knows them by.
const CODECS = [
  ["flac", ['audio/mp4; codecs="flac"', 'audio/mp4; codecs="fLaC"']],
  ["opus", ['audio/mp4; codecs="opus"']],
  ["aac", ['audio/mp4; codecs="mp4a.40.2"']],
];
// The stream comes in real time, a fragment at a time: the page plays this far behind the newest
// audio it holds, so a fragment that comes late doesn't run it dry. It plays from there once it
// holds that much, at the start and after it ran dry; past BEHIND it catches up to it.
const CUSHION = 0.6;
const BEHIND = 2;
// Played audio kept behind the current time.
const KEPT = 20;

let own = null;
let player = null;
let playback = null;
let picture = null;

function streamFormat() {
  for (const [codec, types] of CODECS) {
    const type = types.find((type) => MediaSourceKind?.isTypeSupported(type));
    if (type) return { codec, type };
  }
  return null;
}

function buffered(audio) {
  const ranges = audio.buffered;
  return ranges.length ? { start: ranges.start(0), end: ranges.end(ranges.length - 1) } : null;
}

function feed() {
  const { buffer, pending, audio } = player || {};
  if (!buffer || buffer.updating) return;
  const range = buffered(audio);
  if (range && audio.currentTime - range.start > KEPT * 2) {
    buffer.remove(range.start, audio.currentTime - KEPT);
    return;
  }
  if (!pending.length) {
    if (range && audio.currentTime < range.start) audio.currentTime = range.start;
    if (range && range.end - audio.currentTime > BEHIND) audio.currentTime = range.end - CUSHION;
    if (player.filling && range && range.end - audio.currentTime >= CUSHION) {
      player.filling = false;
      if (soundWanted()) audio.play().catch(() => {});
    }
    return;
  }
  const size = pending.reduce((sum, chunk) => sum + chunk.length, 0);
  const bytes = new Uint8Array(size);
  let offset = 0;
  for (const chunk of pending.splice(0)) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  buffer.appendBuffer(bytes);
}

function stopPlayer() {
  stopPicture();
  if (!player) return;
  player.abort.abort();
  player.audio.pause();
  player.audio.removeAttribute("src");
  player = null;
}

// What the media stream carries: frames of a kind (0 the sound, 1 the picture, 2 the empty one
// that opens it, 16 more for a header) and a four-byte length.
const SOUND = 0, PICTURE = 1, HEADER = 16;

async function readStream(current) {
  const response = await fetch(`/api/output/stream?codec=${current.format.codec}`, {
    signal: current.abort.signal,
    headers: browserHeaders(),
  });
  if (!response.ok) throw new Error((await response.json()).error);
  current.connected();
  const reader = response.body.getReader();
  let held = new Uint8Array(0);
  for (;;) {
    const { value, done } = await reader.read();
    if (done || player !== current) break;
    const joined = new Uint8Array(held.length + value.length);
    joined.set(held);
    joined.set(value, held.length);
    let offset = 0;
    while (joined.length - offset >= 5) {
      const length = new DataView(joined.buffer, joined.byteOffset + offset + 1, 4).getUint32(0);
      if (joined.length - offset - 5 < length) break;
      const kind = joined[offset];
      const bytes = joined.slice(offset + 5, offset + 5 + length);
      offset += 5 + length;
      if ((kind & ~HEADER) === SOUND) current.pending.push(bytes);
      else if ((kind & ~HEADER) === PICTURE) takePicture(bytes, (kind & HEADER) !== 0);
    }
    held = joined.slice(offset);
    feed();
  }
}

// Starts playing in the click that chose the page, which is what lets a page play sound.
// Resolves once the stream is open, so the engine has somewhere to play.
function startPlayer() {
  if (player) return player.ready;
  const format = streamFormat();
  if (!format) return Promise.reject(new Error(tr("This browser can't play Rufin's stream")));
  const audio = new Audio();
  audio.disableRemotePlayback = true;
  const source = new MediaSourceKind();
  audio.src = URL.createObjectURL(source);
  // Played within the click that chose the page, which lets it play later; it waits for its
  // cushion first.
  audio.play().catch(() => {});
  audio.pause();
  const current = { audio, source, format, pending: [], buffer: null, abort: new AbortController(), filling: true };
  audio.addEventListener("waiting", () => {
    if (player !== current || current.filling) return;
    current.filling = true;
    audio.pause();
  });
  player = current;
  current.ready = new Promise((resolve, reject) => {
    current.connected = resolve;
    source.addEventListener(
      "sourceopen",
      () => {
        current.buffer = source.addSourceBuffer(format.type);
        current.buffer.addEventListener("updateend", feed);
        readStream(current)
          .catch((error) => {
            if (!current.abort.signal.aborted) reject(error);
          })
          .finally(() => {
            // The stream ended: the server dropped a page that fell behind, or went away.
            if (player === current && !current.abort.signal.aborted) {
              stopPlayer();
              if (playback?.stream_output === own) run(startPlayer);
            }
          });
      },
      { once: true },
    );
  });
  return current.ready;
}

function report() {
  if (!player) return;
  const range = buffered(player.audio);
  const lag = range ? Math.max(0, range.end - player.audio.currentTime) : 0;
  const playing = !player.audio.paused && player.audio.currentTime > 0;
  api("/output/report", "POST", { lag_ms: Math.round(lag * 1000), playing }).catch(() => {});
}

function showMediaSession(value) {
  if (!("mediaSession" in navigator)) return;
  const track = value?.current?.track;
  navigator.mediaSession.metadata = track
    ? new MediaMetadata({
        title: track.title || "",
        artist: track.artist || "",
        album: track.album || "",
        artwork: track.uri
          ? [{ src: `/api/artwork?${new URLSearchParams({ uri: track.uri, size: 512 })}`, sizes: "512x512" }]
          : [],
      })
    : null;
  navigator.mediaSession.playbackState = value?.state === "playing" ? "playing" : "paused";
}

// The picture of what plays, while this page is the output: a stream of its own, on the sound's
// timeline, shown in one place as GTK shows it and kept in step with the sound.
function avcCodec(bytes) {
  for (let index = 0; index + 11 < bytes.length; index++) {
    if (bytes[index] === 0x61 && bytes[index + 1] === 0x76 && bytes[index + 2] === 0x63 && bytes[index + 3] === 0x43) {
      const hex = (value) => value.toString(16).padStart(2, "0");
      return `video/mp4; codecs="avc1.${hex(bytes[index + 5])}${hex(bytes[index + 6])}${hex(bytes[index + 7])}"`;
    }
  }
  return null;
}

function stopPicture() {
  if (!picture) return;
  picture.video.remove();
  picture = null;
  setVideoRatio(null);
}

function feedPicture() {
  const { buffer, pending, video } = picture || {};
  if (!buffer || buffer.updating || !pending.length) return;
  const range = buffered(video);
  if (range && video.currentTime - range.start > KEPT * 2) {
    buffer.remove(range.start, video.currentTime - KEPT);
    return;
  }
  // A header in another profile switches the buffer to it before its bytes go in.
  if (typeof pending[0] === "string") {
    buffer.changeType?.(pending.shift());
    if (!pending.length) return;
  }
  const next = pending.findIndex((chunk) => typeof chunk === "string");
  const chunks = pending.splice(0, next < 0 ? pending.length : next);
  const bytes = new Uint8Array(chunks.reduce((sum, chunk) => sum + chunk.length, 0));
  let offset = 0;
  for (const chunk of chunks) {
    bytes.set(chunk, offset);
    offset += chunk.length;
  }
  buffer.appendBuffer(bytes);
}

// The latest picture header: a picture view that starts later begins from it.
let pictureHeader = null;

function takePicture(bytes, header) {
  if (header) pictureHeader = bytes;
  const current = picture;
  if (!current) return;
  if (!current.buffer) {
    if (!header && !pictureHeader) return;
    // The init segment names the codec Media Source is asked for.
    const codec = avcCodec(pictureHeader);
    if (!codec || !MediaSourceKind.isTypeSupported(codec)) return;
    if (current.source.readyState !== "open") {
      current.waiting.push(bytes);
      return;
    }
    current.buffer = current.source.addSourceBuffer(codec);
    current.codec = codec;
    current.buffer.addEventListener("updateend", feedPicture);
    if (!header) current.pending.push(pictureHeader);
    current.pending.push(...current.waiting.splice(0));
  } else if (header) {
    // The encoder refined its picture: a new header, perhaps in another profile.
    const codec = avcCodec(bytes);
    if (codec && codec !== current.codec) {
      current.codec = codec;
      current.pending.push(codec);
    }
  }
  current.pending.push(bytes);
  feedPicture();
}

function startPicture() {
  if (picture || !MediaSourceKind) return;
  const video = document.createElement("video");
  video.className = "output-picture";
  video.muted = true;
  video.playsInline = true;
  video.disableRemotePlayback = true;
  const source = new MediaSourceKind();
  video.src = URL.createObjectURL(source);
  picture = { video, source, pending: [], waiting: [], buffer: null };
  source.addEventListener("sourceopen", () => {
    if (picture?.source === source && pictureHeader) takePicture(pictureHeader, true);
  }, { once: true });
}

// GTK's places: the fullscreen player's cover while it shows, else the sidebar where Show in
// right sidebar puts it, else the bar's cover.
function placePicture() {
  if (!picture) return;
  const fullscreen = !$("fullscreen-player").hidden;
  const sidebar = !fullscreen && appLayout.video_in_sidebar && $("app").dataset.right !== "hidden";
  const place = fullscreen ? $("fullscreen-cover") : sidebar ? $("visualizer-panel") : $("mini-cover");
  if (picture.video.parentElement !== place) place.append(picture.video);
  if (sidebar) $("visualizer-panel").hidden = false;
}

// The picture plays where the sound is, and shows only while what plays has one.
function stepPicture() {
  if (!picture || !player) return;
  placePicture();
  const { video } = picture;
  const sound = player.audio.currentTime;
  const range = buffered(video);
  const has = !!range && sound >= range.start - 0.5 && sound <= range.end + 0.5 && playback?.current?.video === true;
  video.hidden = !has;
  // The covers take the shape of the picture that shows, as GTK's do.
  setVideoRatio(has && video.videoHeight ? video.videoWidth / video.videoHeight : null);
  if (!has) return;
  const off = video.currentTime - sound;
  if (Math.abs(off) > 0.25) video.currentTime = sound;
  else video.playbackRate = Math.min(Math.max(1 - off * 0.5, 0.9), 1.1);
  if (player.audio.paused !== video.paused) (player.audio.paused ? video.pause() : video.play()).catch?.(() => {});
}

// Follows what the controlled Rufin does while this page is its output.
// What plays plays here.
function soundWanted() {
  return playback?.stream_output === own && (playback.state === "playing" || playback.state === "buffering");
}

function followOutput(value) {
  playback = value;
  const title = value?.stream_output && value.stream_output === own ? tr("This browser") : value?.output_title;
  $("playback-output-button").title = title || tr("This device");
  $("playback-output-button").classList.toggle("active-output", !!title);
  if (!player) return;
  if (value?.stream_output !== own) {
    player.audio.pause();
    stopPicture();
    return;
  }
  if (appLayout.show_video) startPicture();
  const playing = soundWanted();
  if (playing && player.audio.paused && !player.filling) player.audio.play().catch(() => {});
  if (!playing && !player.audio.paused) player.audio.pause();
  // What is buffered was sent before the seek: the page goes on from what is sent next.
  if ((value.notices || []).some((notice) => notice.type === "position_discontinuity")) {
    const range = buffered(player.audio);
    if (range) player.audio.currentTime = range.end;
  }
  showMediaSession(value);
}

function command(action, payload) {
  run(() => api(`/playback/${action}`, "POST", payload));
}

function initMediaSession() {
  if (!("mediaSession" in navigator)) return;
  const actions = {
    play: () => command("play"),
    pause: () => command("pause"),
    nexttrack: () => command("next"),
    previoustrack: () => command("previous"),
    seekto: (details) => command("seek", { position_ms: Math.round(details.seekTime * 1000) }),
  };
  for (const [action, handler] of Object.entries(actions)) {
    try {
      navigator.mediaSession.setActionHandler(action, handler);
    } catch {}
  }
}

function status(text, busy, error = false) {
  $("playback-output-status").hidden = !text;
  $("playback-output-status").classList.toggle("error", error);
  $("playback-output-status").querySelector(".spinner").hidden = !busy;
  $("playback-output-status-text").textContent = text || "";
}

function outputRow(output) {
  const row = el("button", "playback-output-row");
  row.type = "button";
  if (output.kind === "remote" && output.protocol === "rufin_connect") row.append(icon("rufin-phonelink-symbolic"));
  row.append(el("span", "playback-output-name", output.title));
  if (output.detail) row.append(el("span", "playback-output-kind", output.detail));
  if (output.selected) {
    row.classList.add("selected-output");
    row.append(icon("rufin-object-select-symbolic"));
  }
  row.addEventListener("click", () => choose(output));
  if (!output.selected || output.live === undefined) return row;
  // The selected renderer's route, as a switch under it.
  const live = el("label", "pref-row playback-output-live");
  const label = el("span", "pref-label");
  label.append(el("span", "", output.live_title), el("small", "", output.live_subtitle));
  const toggle = el("input");
  toggle.type = "checkbox";
  toggle.setAttribute("role", "switch");
  toggle.checked = output.live;
  toggle.addEventListener("change", () => {
    status(tr("Connecting to {device}...", { device: output.title }), true);
    api("/outputs/live", "POST", { id: output.id, name: output.name, live: toggle.checked })
      .then(() => status(null, false))
      .catch((error) => {
        toggle.checked = !toggle.checked;
        status(error.message, false, true);
      });
  });
  live.append(label, toggle);
  const group = document.createDocumentFragment();
  group.append(row, live);
  return group;
}

let added = null;
function showOutputs(result) {
  own = result.own;
  const rows = result.outputs.map(outputRow);
  // Renderers added by address the host can't reach: shown, not chosen. Add renderer by
  // address ends the list.
  if (added) {
    for (const renderer of added.renderers.filter((renderer) => renderer.error)) {
      const row = el("button", "playback-output-row");
      row.type = "button";
      row.disabled = true;
      const name = el("span", "playback-output-name");
      name.append(el("span", "", renderer.entry), el("small", "renderer-unreachable", added.texts.unreachable));
      row.append(name);
      rows.push(row);
    }
    const add = el("button", "playback-output-row renderer-add");
    add.type = "button";
    add.append(icon("rufin-list-add-symbolic"), el("span", "", added.texts.add_by_address));
    add.addEventListener("click", () => {
      $("playback-output").hidePopover();
      run(() => openDialog(null));
    });
    rows.push(add);
  }
  $("playback-output-list").replaceChildren(...rows);
}

let listing = null;
async function listOutputs() {
  listing?.abort();
  const signal = (listing = new AbortController()).signal;
  added = await listRenderers().catch(() => null);
  showOutputs(await api("/outputs", "GET", undefined, signal));
  status(tr("Searching for devices..."), true);
  try {
    const found = await api("/outputs?discover=true", "GET", undefined, signal);
    added = await listRenderers().catch(() => added);
    showOutputs(found);
    status(null, false);
  } catch (error) {
    if (!signal.aborted) status(error.message, false, true);
  }
}

function choose(output) {
  status(tr("Connecting to {device}...", { device: output.title }), true);
  $("playback-output-list").inert = true;
  // Only the click itself may start the page's sound.
  const ready = output.kind === "stream" && output.id === own ? startPlayer() : Promise.resolve();
  ready
    .then(() => {
      const choice =
        output.kind === "remote"
          ? { kind: "remote", id: output.id, name: output.name, protocol: output.protocol }
          : output.kind === "stream"
            ? { kind: "stream", id: output.id }
            : { kind: "local" };
      return api("/outputs", "POST", choice);
    })
    .then(() => {
      status(null, false);
      $("playback-output").hidePopover();
    })
    .catch((error) => status(error.message, false, true))
    .finally(() => ($("playback-output-list").inert = false));
}

function init() {
  $("playback-output-button").removeAttribute("popovertarget");
  $("playback-output-button").addEventListener("click", () => {
    if ($("playback-output").matches(":popover-open")) $("playback-output").hidePopover();
    else openPopup($("playback-output"), $("playback-output-button"));
  });
  $("playback-output").addEventListener("toggle", (event) => {
    if (event.newState === "open") run(listOutputs);
    else listing?.abort();
  });
  initMediaSession();
  setInterval(report, 1000);
  setInterval(stepPicture, 250);
}

// Which output this page is, once it is signed in.
function watch(signal) {
  api("/outputs", "GET", undefined, signal)
    .then(showOutputs)
    .catch(() => {});
}

export { init, followOutput, watch };
