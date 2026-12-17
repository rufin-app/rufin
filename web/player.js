import { tr } from "./ui.js";
import { followOutput } from "./output.js";
import {
  calm,
  closeFullscreen,
  clearSticky,
  cover,
  openFullscreen,
  openPopup,
  toneBar,
  togglePane,
  $,
  el,
  icon,
  notice,
  noticeError,
  run,
  setIcon,
  setSticky,
  showFavorite,
  slideText,
  time,
} from "./ui.js";

import { api, session, state } from "./connection.js";

import { markCurrent, navigate, openLinks, setFavorite } from "./library.js";
import { showQueueMenu } from "./queue.js";
import { openLyricsSettings, showSettings } from "./preferences.js";
import { initLyricsEditor, shiftEditText, showLyricsEdit } from "./lyrics-edit.js";
import { followPlayback } from "./bit-perfect.js";

let receivedAt = 0;

let seeking = false;

let seekPreview = null;

let lyricsDocument = null;

// The offset the person set for the lyrics on show, in the core's sense: a positive one
// shows the lines earlier. It goes with those lyrics.
let lyricsOffset = 0;
let lyricsKey = null;
// The offset the offset editor opened with, which Cancel restores; null while it is closed.
let syncStart = null;
// The offset the lyrics editor opened with, for when the lyrics it opened on come back.
let restoredOffset = null;

// Milliseconds a pixel of the ruler stands for, and what its steps move by.
const RULER_MILLIS_PER_PIXEL = 5;
const RULER_DRAG_STEP = 10;
const RULER_WHEEL_STEP = 50;
const RULER_LABEL_MILLIS = 250;

let coverRequest = null;
// The cover a radio station plays under, which follows the song it announces.
let livePicture = null;
// The ring around Play shows once a refill lasts half a second, as GTK's does; an ordinary
// start or seek is over before then.
let refillTimer = null;

function showRefill(refilling) {
  const ring = $("play-pause").lastElementChild;
  if (!refilling) {
    clearTimeout(refillTimer);
    refillTimer = null;
    ring.hidden = true;
  } else if (ring.hidden && refillTimer === null) {
    refillTimer = setTimeout(() => {
      refillTimer = null;
      ring.hidden = false;
    }, 500);
  }
}

// A radio station has nowhere to skip to and no library track to favorite; a room's Auto DJ is its
// host's to turn on and off. A room member without control of playback can't go back or seek,
// and Next votes to skip.
function showModes() {
  const playback = state.playback;
  const live = !!playback?.current?.live;
  const room = state.room;
  const voting = !!room && !room.can_control;
  $("previous").disabled = live || voting;
  $("next").disabled = live;
  $("seek").disabled = !playback?.current?.track || !playback.can_seek || voting;
  for (const id of ["auto-dj", "welcome-auto-dj"]) $(id).disabled = !!room && !room.hosting;
  const next = $("next");
  const values = { votes: room?.votes, needed: room?.votes_needed };
  next.title = !voting ? "" : room.voted
    ? tr("Take back your vote · {votes} of {needed}", values)
    : tr("Vote to skip · {votes} of {needed}", values);
  if (voting) next.setAttribute("aria-pressed", String(room.voted));
  else next.removeAttribute("aria-pressed");
  $("next-votes").hidden = !voting || !room.votes;
  $("next-votes").textContent = voting ? `${room.votes}/${room.votes_needed}` : "";
}

function showPlayback(value) {
  followOutput(value);
  if (
    seekPreview != null &&
    !seeking &&
    (value?.current?.media_uri !== state.currentMediaUri ||
      value?.current?.run !== state.currentRun ||
      !value?.can_seek ||
      Math.abs((value?.position_ms || 0) - seekPreview) <= 1500 ||
      value?.error)
  )
    seekPreview = null;
  state.playback = value;
  receivedAt = performance.now();
  const track = value?.current?.track;
  $("player-menu").disabled = !track;
  // The Video switch, on the fullscreen player's cover.
  const video = value?.current?.video;
  $("fullscreen-video").hidden = video == null;
  $("fullscreen-video").setAttribute("aria-pressed", String(video === true));
  for (const [id, text] of [
    ["player-title", track?.title || tr("Nothing playing")],
    ["player-artist", track?.artist || ""],
    ["player-album", track?.album || ""],
    ["fullscreen-title", track?.title || tr("Nothing playing")],
    ["fullscreen-artist", track?.artist || ""],
    ["fullscreen-album", track?.album || ""],
    ["fullscreen-strip-title", track?.title || tr("Nothing playing")],
    ["fullscreen-strip-byline", [track?.artist, track?.album].filter(Boolean).join(" · ")],
  ])
    if ($(id).textContent !== text || !$(id).classList.contains("text-slide")) {
      $(id).textContent = text;
      $(id).title = text;
      slideText($(id));
    }
  const labels = value?.current?.labels || [];
  if ($("fullscreen-meta").textContent !== labels.join(""))
    $("fullscreen-meta").replaceChildren(...labels.map((label) => el("span", "", label)));
  followPlayback(value);
  // The mini player's top bar names what plays, as GTK's window title does.
  $("mini-title").textContent = track ? [track.title, track.artist].filter(Boolean).join(" · ") : "";
  const playing = ["playing", "resolving", "buffering"].includes(value?.state);
  $("play-pause").setAttribute(
    "aria-label",
    playing ? tr("Pause") : tr("Play"),
  );
  setIcon($("play-pause").firstElementChild, playing ? "rufin-media-playback-pause-symbolic" : "rufin-media-playback-start-symbolic");
  showRefill(!!value?.refilling);
  $("shuffle").setAttribute("aria-pressed", String(value?.shuffle || false));
  $("repeat").setAttribute(
    "aria-pressed",
    String(value?.repeat !== "off" && !!value),
  );
  setIcon(
    $("repeat").firstElementChild,
    value?.repeat === "one" ? "rufin-repeat-one-symbolic" : "rufin-repeat-symbolic",
  );
  const repeatLabel = {
    off: tr("Repeat off"),
    all: tr("Repeat all"),
    one: tr("Repeat one"),
  }[value?.repeat || "off"];
  $("repeat").title = repeatLabel;
  $("auto-dj").setAttribute("aria-pressed", String(value?.auto_dj || false));
  $("welcome-auto-dj").checked = value?.auto_dj || false;
  showSleepTimer(value?.sleep_timer || null);
  $("repeat").setAttribute("aria-label", repeatLabel);
  $("mute").setAttribute("aria-pressed", String(value?.muted || false));
  $("mute").setAttribute(
    "aria-label",
    value?.muted ? tr("Unmute") : tr("Mute"),
  );
  if (!volumeEditing && !sendingVolume && !volumeRequest)
    $("volume").value = value?.volume ?? 1;
  // A held output with no level of its own plays at its fixed level; mute still silences it.
  const fixedVolume = !!value?.current?.fixed_volume;
  $("volume").disabled = fixedVolume;
  $("volume").title = fixedVolume ? tr("Fixed level") : "";
  updateVolumeIcon();
  const live = !!value?.current?.live;
  $("app").toggleAttribute("data-live", live);
  showModes();
  $("current-favorite").disabled = !track || live;
  $("seek").max = Math.max(1, value?.duration_ms || 0);
  $("duration").textContent = time(value?.duration_ms);
  const mediaChanged = state.currentMediaUri !== (value?.current?.media_uri ?? null);
  if (mediaChanged || state.currentRun !== (value?.current?.run ?? null)) {
    state.currentMediaUri = value?.current?.media_uri ?? null;
    state.currentRun = value?.current?.run ?? null;
    showLyrics({ state: "empty" });
    if (track)
      run(async () => {
        await api("/lyrics", "POST", {});
        showLyrics(await api("/lyrics"));
      });
  }
  // The cover belongs to the media, not to the run playing it.
  const picture = value?.current?.picture ?? null;
  if (mediaChanged || picture !== livePicture) {
    livePicture = picture;
    coverRequest?.abort();
    coverRequest = new AbortController();
    if (!track) {
      $("mini-cover").replaceChildren(icon("rufin-symbolic"));
      delete $("mini-cover").dataset.coverIdentity;
      delete $("mini-cover").dataset.coverFull;
    }
    if (track) {
      const signal = AbortSignal.any([session.signal, coverRequest.signal]);
      run(async () => {
        const shown = await cover(
          $("mini-cover"),
          picture ? { picture, original: true } : { uri: track.uri, original: true },
          signal,
          track.artwork_previews?.[0],
        );
        if (!shown && !signal.aborted)
          $("mini-cover").replaceChildren(icon(live ? "rufin-radio-station-symbolic" : "rufin-symbolic"));
      });
    }
  }
  // The heart shows the playback row's favorite, which follows every committed change.
  showFavorite($("current-favorite"), !!track?.favorite);
  for (const item of value?.notices || []) {
    if (item.type === "message") notice(item.text);
    if (item.type !== "operation_failed") continue;
    const message = [
      "Not Found",
      "File not found",
      "Resource not found",
      "Resource not found.",
      "the configured source no longer exists",
      "Could not play this track",
    ].includes(item.error)
      ? tr("Could not play this track")
      : ({
          "Track unavailable": tr("Track unavailable"),
          "Format not supported": tr("Format not supported"),
          "Couldn't decode this track": tr("Couldn't decode this track"),
          "Access denied": tr("Access denied"),
          "Couldn't connect to the server": tr("Couldn't connect to the server"),
          "Audio output failed": tr("Audio output failed"),
        })[item.error] || item.error;
    noticeError(message);
  }
  markCurrent();
  updatePosition();
}

// The Japanese dictionary's download, as GTK shows it: progress while it downloads, a failure
// with Retry, and once that private mode keeps it from downloading.
let dictionaryStatus = null;

function showDictionary(status) {
  const previous = dictionaryStatus;
  dictionaryStatus = status;
  if (status === "downloading")
    setSticky("japanese-dictionary", { title: tr("Downloading Japanese dictionary..."), progress: null });
  else if (status === "failed")
    setSticky("japanese-dictionary", {
      title: tr("Couldn’t download Japanese dictionary"),
      action: { label: tr("Retry"), run: () => api("/lyrics/dictionary", "POST") },
    });
  else clearSticky("japanese-dictionary");
  if (status === "private" && previous && previous !== "private")
    notice(tr("Private mode is on, so Rufin does not download the Japanese dictionary"));
}

// The lyrics on show with how they show, as core prepared them, and the panes that draw them:
// the panel's and, while the lyrics settings are open, their stage.
let lyricsValue = null;
const lyricsPanes = [];

function showLyrics(value) {
  if (
    value.media_uri &&
    (value.media_uri !== state.currentMediaUri || value.run !== state.currentRun)
  )
    return;
  lyricsValue = value;
  lyricsDocument = value.document || null;
  // The same lyrics keep their offset while how they show changes.
  const key = lyricsDocument
    ? `${value.media_uri}\n${JSON.stringify([lyricsDocument.offset_millis, lyricsDocument.lines.map((line) => [line.start_millis, line.text])])}`
    : null;
  if (key !== lyricsKey) {
    lyricsKey = key;
    setSyncing(null);
    setLyricsOffset(restoredOffset?.key === key ? restoredOffset.offset : 0);
    restoredOffset = null;
  }
  $("lyrics-controls").hidden = !lyricsDocument || syncStart != null;
  for (const pane of lyricsPanes) renderLyrics(pane);
  showLyricsEdit(value);
  updatePosition();
}

const lyricsKeyNow = () => lyricsKey;
const lyricsOffsetNow = () => lyricsOffset;

// Cancelling the lyrics editor gives back the offset it opened with, once the lyrics it opened
// on show again.
function restoreLyricsOffset(offset, key) {
  if (key === lyricsKey) setLyricsOffset(offset);
  else restoredOffset = { offset, key };
}

function lyricsPane(container) {
  let pane = lyricsPanes.find((pane) => pane.container === container);
  if (!pane) lyricsPanes.push((pane = { container, rows: [], active: -1 }));
  return pane;
}

// How the lyrics show, on the pane's own element: a pane in the fullscreen player takes the
// fullscreen font, and every other the sidebar's.
function applyLyricsDisplay(container, display) {
  const style = container.style;
  style.setProperty("--lyrics-inactive-opacity", display.inactive_opacity);
  style.setProperty("--lyrics-inactive-scale", display.inactive_scale);
  style.setProperty("--lyrics-spacing", `${display.line_spacing / 2}px`);
  for (const scope of ["sidebar", "fullscreen"]) {
    const { font_family: family, font_size: size } = display[scope];
    style.setProperty(`--lyrics-${scope}-size`, `${size}px`);
    if (family) style.setProperty(`--lyrics-${scope}-family`, `"${family.replace(/["\\]/g, "\\$&")}", sans-serif`);
    else style.removeProperty(`--lyrics-${scope}-family`);
  }
  if (display.highlight_color) style.setProperty("--lyrics-highlight", display.highlight_color);
  else style.removeProperty("--lyrics-highlight");
  container.dataset.alignment = display.alignment;
}

// A setting being dragged shows on the lines before it is stored.
function previewLyricsDisplay(change) {
  if (!lyricsValue?.display) return;
  for (const pane of lyricsPanes) applyLyricsDisplay(pane.container, { ...lyricsValue.display, ...change });
}

// The lines as GTK's lyrics pane draws them: each cue line of a karaoke line with its singer,
// its text highlighting as it is sung, furigana over it and romaji under it; any other line with
// its readings; then the line's translation.
function renderLyrics(pane) {
  const { container } = pane;
  pane.rows = [];
  pane.active = -1;
  pane.synced = false;
  container.replaceChildren();
  if (lyricsValue?.display) applyLyricsDisplay(container, lyricsValue.display);
  if (!lyricsDocument) {
    container.append(
      el(
        "p",
        "empty-note",
        lyricsValue?.state === "loading"
          ? tr("Finding lyrics...")
          : lyricsValue?.state === "instrumental"
            ? tr("Instrumental")
            : tr("No lyrics available."),
      ),
    );
    return;
  }
  const display = lyricsValue.display;
  const documentOffset = lyricsDocument.offset_millis || 0;
  // A line or a word is played from its own time, with the offset its file declares taken off.
  const seekTo = (start) => run(() => activateLine(Math.max(0, start - documentOffset)));
  for (const [lineIndex, line] of lyricsDocument.lines.entries()) {
    if (!line.text.trim()) continue;
    const highlights = [];
    const karaoke = display.karaoke && line.cue_lines.length > 0;
    const row = el(line.start_millis == null ? "div" : "button", "lyric-row");
    if (karaoke)
      for (const cueLine of line.cue_lines)
        row.append(cuePart(cueLine, line, display, highlights, seekTo));
    else if (display.show_furigana && line.reading?.segments.length) {
      const surface = el("span", "lyric-line lyric-ruby-line");
      for (const segment of line.reading.segments)
        surface.append(rubySegment(segment, el("span", "lyric-reading-surface", segment.surface), null));
      row.append(surface);
    } else row.append(el("span", "lyric-line", line.text));
    if (display.show_romanization && !karaoke) {
      const romanization = line.reading?.romanization || line.pronunciation;
      if (romanization) row.append(el("span", "lyric-line lyric-romanization", romanization));
    }
    if (line.translation) row.append(el("span", "lyric-line lyric-translation", line.translation));
    if (line.start_millis != null) {
      row.type = "button";
      row.title = tr("Seek to {time}", {
        time: time(Math.max(0, line.start_millis - documentOffset - lyricsOffset)),
      });
      row.addEventListener("click", () => seekTo(line.start_millis));
    }
    container.append(row);
    pane.rows.push({ lineIndex, row, highlights });
  }
}

// One singer's part of a karaoke line.
function cuePart(cueLine, line, display, highlights, seekTo) {
  const part = el("span", "lyric-cue-part");
  const agent = lyricsDocument.agents?.find((agent) => agent.id === cueLine.agent_id);
  if (agent) {
    part.classList.add(`lyric-agent-${agent.role.toLowerCase()}`);
    if (agent.name) part.append(el("span", "lyric-agent-name", agent.name));
  }
  // A click on a sung word plays from that word rather than from its line.
  const seekable = (node, at) => {
    const cue = cueLine.cues.findLast((cue) => cue.start <= at);
    if (!cue) return;
    node.addEventListener("click", (event) => {
      event.stopPropagation();
      seekTo(cue.start_millis);
    });
  };
  const surface = (start, end) => {
    const node = el("span", "lyric-reading-surface");
    for (const span of cueLine.surface.filter((span) => span.start >= start && span.start < end)) {
      const piece = el("span", "", cueLine.text.slice(span.start, span.end));
      karaokeText(piece, span.timings, highlights);
      seekable(piece, span.start);
      node.append(piece);
    }
    return node;
  };
  const reading = cueLine.reading;
  const sung = el("span", "lyric-line");
  if (display.show_furigana && reading?.segments.length) {
    sung.classList.add("lyric-ruby-line");
    let cursor = 0;
    for (const segment of reading.segments) {
      const start = cursor;
      cursor += segment.surface.length;
      sung.append(rubySegment(segment, surface(start, cursor), highlights));
    }
  } else if (cueLine.text) sung.append(surface(0, cueLine.text.length));
  part.append(sung);
  if (display.show_romanization) {
    const romanization = el("span", "lyric-line lyric-romanization");
    if (reading) {
      for (const word of reading.words) {
        if (word.spaced) romanization.append(" ");
        const node = el("span", "", word.text);
        karaokeText(node, word.timings, highlights);
        seekable(node, word.start);
        romanization.append(node);
      }
    } else if (line.cue_lines.length === 1 && line.pronunciation) romanization.append(line.pronunciation);
    if (romanization.childNodes.length) part.append(romanization);
  }
  return part;
}

// A word with its reading over it; a word without one keeps the reading's room, so the words
// of a line stand on one baseline.
function rubySegment(segment, surface, highlights) {
  const node = el("span", "lyric-ruby");
  const furigana = el("span", "lyric-furigana", segment.furigana || "\u00a0");
  if (segment.furigana && highlights) karaokeText(furigana, segment.timings, highlights);
  node.append(furigana, surface);
  return node;
}

function karaokeText(node, timings, highlights) {
  if (!timings?.length) return;
  node.classList.add("lyric-karaoke");
  highlights.push({ node, timings, progress: 0 });
}

// KaraokeTiming::progress: how much of its text a timing has sung at `position`.
function timingProgress(timing, position) {
  const { start_millis: start, end_millis: end } = timing;
  const sung =
    position <= start ? 0 : end != null && end > start ? Math.min(1, Math.max(0, (position - start) / (end - start))) : 1;
  return Math.min(1, Math.max(0, (sung - timing.from) / (timing.to - timing.from))) * timing.weight;
}

function setHighlights(row, position) {
  for (const highlight of row.highlights) {
    const progress = Math.min(1, Math.max(0, highlight.timings.reduce((sum, timing) => sum + timingProgress(timing, position), 0)));
    if (progress === highlight.progress) continue;
    highlight.progress = progress;
    highlight.node.style.setProperty("--sung", `${progress * 100}%`);
  }
}

// active_lyrics_line_index: the last line to have started, unless it is a blank one.
function activeLyricsLine(lines, position) {
  let active = -1;
  for (const [index, line] of lines.entries())
    if (line.start_millis != null && line.start_millis <= position && (active < 0 || line.start_millis >= lines[active].start_millis))
      active = index;
  return active >= 0 && lines[active].text.trim() ? active : -1;
}

function updateLyrics(position) {
  if (!lyricsDocument) return;
  const lines = lyricsDocument.lines;
  // Untimed lyrics show every line as current.
  const all = lines.length > 0 && lines.every((line) => line.start_millis == null);
  const active = activeLyricsLine(lines, position);
  for (const pane of lyricsPanes) {
    const previous = pane.active;
    pane.active = active;
    // A jump sets every line's highlight; playing on only moves the lines it leaves and reaches.
    const full = !pane.synced || (previous !== active && (active < previous || active > previous + 1));
    pane.synced = true;
    for (const row of pane.rows) {
      if (!full && row.lineIndex !== previous && row.lineIndex !== active) continue;
      row.row.classList.toggle("active", all || row.lineIndex === active);
      setHighlights(row, position);
    }
    if (previous !== active && active >= 0) scrollLyrics(pane);
  }
}

// While a line is being sung its highlight moves every frame.
let lyricsFrame = null;
function followLyrics() {
  if (lyricsFrame != null) return;
  lyricsFrame = requestAnimationFrame(() => {
    lyricsFrame = null;
    updateLyrics(lyricsPosition());
    const row = lyricsPanes[0]?.rows.find((row) => row.lineIndex === lyricsPanes[0].active);
    if (state.playback?.state === "playing" && !document.hidden && seekPreview == null && row?.highlights.length) followLyrics();
  });
}

const lyricsPosition = () => currentPosition() + (lyricsDocument?.offset_millis || 0) + lyricsOffset;

async function seek(position) {
  seekPreview = position;
  updatePosition();
  try {
    await api("/playback/seek", "POST", { position_ms: position });
  } catch (error) {
    seekPreview = null;
    updatePosition();
    throw error;
  }
}

// While the offset editor is open a line sets the offset to start now; otherwise it is seeked to.
async function activateLine(lineStart) {
  if (syncStart == null) return seek(Math.max(0, lineStart - lyricsOffset));
  const picked = await api(
    `/lyrics/line-offset?line_start_millis=${lineStart}&position_millis=${Math.round(currentPosition())}`,
  );
  setLyricsOffset(picked.offset_millis);
  showSyncHint(true);
}

function currentPosition() {
  return (
    seekPreview ??
    Math.min(
      state.playback?.duration_ms || Infinity,
      (state.playback?.position_ms || 0) +
        // Playback moves on at its rate since the position was received.
        (state.playback?.state === "playing"
          ? (performance.now() - receivedAt) * (state.playback?.playback_rate ?? 1)
          : 0),
    )
  );
}

const lyricsOffsetText = (millis) =>
  millis === 0 ? "0 ms" : `${millis > 0 ? "+" : ""}${millis} ms`;

function setLyricsOffset(millis) {
  if (millis !== lyricsOffset) shiftEditText(millis - lyricsOffset);
  lyricsOffset = millis;
  const text = lyricsOffsetText(millis);
  $("lyrics-offset-value").textContent = text;
  $("lyrics-offset-entry").value = text;
  $("lyrics-edit-offset").value = text;
  drawRuler();
  updatePosition();
}

function showSyncHint(picked) {
  $("lyrics-sync-hint").hidden = picked;
  $("lyrics-sync-picked").hidden = !picked;
}

function setSyncing(start) {
  syncStart = start;
  const open = start != null;
  $("lyrics-panel").toggleAttribute("data-syncing", open);
  $("lyrics-sync-dock").hidden = !open;
  $("lyrics-top-controls").hidden = open;
  $("lyrics-controls").hidden = open || !lyricsDocument;
  if (open) {
    showSyncHint(false);
    drawRuler();
    $("lyrics-offset-ruler").focus();
  }
}

// The tape slides under the needle: the offset is the value at the middle. The lyrics pane
// and the editor's Text view each have one.
function drawRuler() {
  for (const ruler of document.querySelectorAll(".lyrics-offset-ruler")) drawRulerIn(ruler);
}

function drawRulerIn(ruler) {
  const tape = ruler.firstElementChild,
    center = ruler.clientWidth / 2;
  ruler.setAttribute("aria-valuenow", lyricsOffset);
  ruler.setAttribute("aria-valuetext", lyricsOffsetText(lyricsOffset));
  tape.style.setProperty("--tape-origin", `${center - lyricsOffset / RULER_MILLIS_PER_PIXEL}px`);
  const reach = center * RULER_MILLIS_PER_PIXEL,
    first = Math.ceil((lyricsOffset - reach) / RULER_LABEL_MILLIS),
    last = Math.floor((lyricsOffset + reach) / RULER_LABEL_MILLIS),
    labels = [];
  for (let step = first; step <= last; step++) {
    const millis = step * RULER_LABEL_MILLIS,
      label = el("span", "", millis === 0 ? "0" : `${millis > 0 ? "+" : ""}${millis}`);
    label.style.left = `${center + (millis - lyricsOffset) / RULER_MILLIS_PER_PIXEL}px`;
    labels.push(label);
  }
  tape.replaceChildren(...labels);
}

function initLyricsOffset() {
  const entry = $("lyrics-offset-entry");
  const move = (millis) => {
    showSyncHint(false);
    setLyricsOffset(millis);
  };
  $("lyrics-offset").addEventListener("click", () => setSyncing(lyricsOffset));
  $("lyrics-sync-done").addEventListener("click", () => setSyncing(null));
  $("lyrics-sync-cancel").addEventListener("click", () => {
    setLyricsOffset(syncStart);
    setSyncing(null);
  });
  $("lyrics-offset-reset").addEventListener("click", () => move(0));
  $("lyrics-save").addEventListener("click", () =>
    run(async () => {
      const saved = await api("/lyrics/save", "POST", { offset_millis: lyricsOffset });
      if (saved.saved) return;
      // The source does not take lyrics: they are saved as a file instead.
      const link = el("a");
      link.href = URL.createObjectURL(new Blob([saved.text], { type: "text/plain" }));
      link.download = `${(state.playback?.current?.track?.title || "lyrics").replace(/[\\/:*?"<>|]/g, "_")}.lrc`;
      link.click();
      URL.revokeObjectURL(link.href);
    }),
  );
  const commit = () => {
    const millis = Number.parseInt(entry.value.replace(/ms\s*$/i, "").trim(), 10);
    if (Number.isFinite(millis)) move(millis);
    else entry.value = lyricsOffsetText(lyricsOffset);
  };
  entry.addEventListener("change", commit);
  for (const ruler of document.querySelectorAll(".lyrics-offset-ruler")) connectRuler(ruler, move);
}

function connectRuler(ruler, move) {
  let drag = null;
  ruler.addEventListener("pointerdown", (event) => {
    drag = { x: event.clientX, start: lyricsOffset };
    ruler.setPointerCapture(event.pointerId);
  });
  ruler.addEventListener("pointermove", (event) => {
    if (!drag) return;
    const steps = Math.round(((drag.x - event.clientX) * RULER_MILLIS_PER_PIXEL) / RULER_DRAG_STEP);
    move(drag.start + steps * RULER_DRAG_STEP);
  });
  for (const type of ["pointerup", "pointercancel"]) ruler.addEventListener(type, () => (drag = null));
  ruler.addEventListener(
    "wheel",
    (event) => {
      event.preventDefault();
      const delta = event.deltaY || -event.deltaX;
      if (delta) move(lyricsOffset - Math.sign(delta) * RULER_WHEEL_STEP);
    },
    { passive: false },
  );
  ruler.addEventListener("keydown", (event) => {
    const step = { ArrowLeft: -RULER_DRAG_STEP, ArrowRight: RULER_DRAG_STEP }[event.key];
    if (!step) return;
    event.preventDefault();
    move(lyricsOffset + step);
  });
  new ResizeObserver(drawRuler).observe(ruler);
}

function updatePosition() {
  const position = currentPosition();
  if (!seeking) {
    $("seek").value = position;
    $("position").textContent = time(position);
  }
  $("seek").style.setProperty(
    "--seek-fill",
    `${(Number($("seek").value) / Number($("seek").max)) * 100}%`,
  );
  updateLyrics(lyricsPosition());
  followLyrics();
}

function scrollLyrics(pane) {
  const scroller = pane.container,
    line = pane.rows.find((row) => row.lineIndex === pane.active)?.row;
  if (!line) return;
  scroller.scrollTo({
    top:
      scroller.scrollTop +
      line.getBoundingClientRect().top -
      scroller.getBoundingClientRect().top -
      scroller.clientHeight / 2 +
      line.offsetHeight / 2,
    behavior: calm() ? "instant" : "smooth",
  });
}

// The lyrics settings show the lines above them, as the pane they were opened from draws them.
function showLyricsStage(container) {
  renderLyrics(lyricsPane(container));
  updatePosition();
}

function hideLyricsStage(container) {
  lyricsPanes.splice(lyricsPanes.findIndex((pane) => pane.container === container), 1);
  container.replaceChildren();
}

function updateVolumeIcon() {
  const volume = Number($("volume").value);
  $("volume").style.setProperty("--volume-fill", `${volume * 100}%`);
  setIcon(
    $("mute").firstElementChild,
    state.playback?.muted || volume <= 0
      ? "rufin-audio-volume-muted-symbolic"
      : volume <= 1 / 3
        ? "rufin-audio-volume-low-symbolic"
        : volume <= 2 / 3
          ? "rufin-audio-volume-medium-symbolic"
          : "rufin-audio-volume-high-symbolic",
  );
}

let volumeEditing = false;

// Moves the volume one volume step up (1) or down (-1), as GTK's keys and wheel do.
function stepVolume(direction) {
  if ($("volume").disabled) return;
  const step = Number($("volume").dataset.step) / 100;
  $("volume").value = Math.min(1, Math.max(0, Number($("volume").value) + direction * step));
  run(() => setVolume(false));
  run(() => setVolume(true));
}

let volumeRequest = null;

let sendingVolume = false;

async function setVolume(persist) {
  volumeRequest = { volume: Number($("volume").value), persist };
  updateVolumeIcon();
  if (sendingVolume) return;
  sendingVolume = true;
  try {
    while (volumeRequest) {
      const request = volumeRequest;
      volumeRequest = null;
      await api("/playback/volume", "POST", request);
    }
  } finally {
    sendingVolume = false;
  }
}

// The fullscreen player's cover and strip show the bar's cover, and the dynamic background and
// the bar's accent are drawn from it.
function mirrorCover() {
  // The picture of what plays has its own place: output.js moves it.
  const copy = () =>
    [...$("mini-cover").children].filter((node) => !node.matches(".output-picture")).map((node) => node.cloneNode(true));
  $("fullscreen-cover").replaceChildren(...copy());
  $("fullscreen-strip-cover").replaceChildren(...copy());
  const images = [...copy(), ...copy()].filter((node) => node.tagName === "IMG");
  for (const image of images) image.addEventListener("load", toneBar, { once: true });
  $("fullscreen-backdrop").replaceChildren(...images);
  toneBar();
}

function init() {
  new MutationObserver(mirrorCover).observe($("mini-cover"), { childList: true });
  mirrorCover();
  $("mini-cover").addEventListener("click", () => {
    if (!state.playback?.current) return;
    openFullscreen();
    run(showSettings);
  });
  $("close-fullscreen").addEventListener("click", closeFullscreen);
  for (const toggle of $("fullscreen-player").querySelectorAll("[data-pane]")) toggle.addEventListener("click", () => togglePane(toggle.dataset.pane));
  $("fullscreen-customize").addEventListener("click", () => {
    const popover = $("fullscreen-settings-popover");
    if (popover.matches(":popover-open")) return popover.hidePopover();
    run(showSettings);
    openPopup(popover, $("fullscreen-customize"), "start");
  });
  // Video: every track with a video plays it, until it is turned off again.
  $("fullscreen-video").addEventListener("click", () => run(async () => {
    const video = state.playback?.current?.video;
    if (video == null) return;
    await api("/preferences", "POST", { operation: "set", path: "/playback/video_mode", value: !video });
  }));
  addEventListener("keydown", (event) => {
    if (event.key === "Escape" && !event.defaultPrevented && !document.querySelector("dialog[open], :popover-open"))
      closeFullscreen();
  });
  $("player-menu").removeAttribute("popovertarget");
  $("player-menu").addEventListener("click", () => {
    if (state.playback?.current)
      run(() => showQueueMenu(state.playback.current, $("player-menu")));
  });
  // A right-click or long press on the fullscreen player's cover or strip opens the same menu.
  for (const node of [$("fullscreen-cover-box"), $("fullscreen-strip")])
    node.addEventListener("contextmenu", (event) => {
      if (!state.playback?.current) return;
      event.preventDefault();
      run(() => showQueueMenu(state.playback.current, node, event));
    });
  const panel = lyricsPane($("lyrics"));
  new ResizeObserver(() => scrollLyrics(panel)).observe($("lyrics"));
  $("lyrics-settings").addEventListener("click", () =>
    run(() => openLyricsSettings(!!$("lyrics-panel").closest("#fullscreen-player"))));
  initLyricsOffset();
  initLyricsEditor();
  for (const [id, field] of [
    ["player-artist", "artist"],
    ["player-album", "album"],
    ["fullscreen-artist", "artist"],
    ["fullscreen-album", "album"],
  ]) {
    $(id).addEventListener("click", () => {
      const current = state.playback?.current;
      // A station's last row names it, and opens the page that shows it on air.
      if (current?.live && field === "album") navigate("Radio");
      else if (current?.track) openLinks(current.track, field, $(id));
    });
  }
  $("play-pause").addEventListener("click", () =>
    run(() =>
      api(
        `/playback/${["playing", "resolving", "buffering"].includes(state.playback?.state) ? "pause" : "play"}`,
        "POST",
        {},
      ),
    ),
  );
  for (const action of ["previous", "next"])
    $(action).addEventListener("click", () =>
      run(() => api(`/playback/${action}`, "POST", {})),
    );
  $("shuffle").addEventListener("click", () =>
    run(() =>
      api("/playback/shuffle", "POST", { enabled: !state.playback?.shuffle }),
    ),
  );
  $("repeat").addEventListener("click", () =>
    run(() =>
      api("/playback/repeat", "POST", {
        mode: { off: "all", all: "one", one: "off" }[
          state.playback?.repeat || "off"
        ],
      }),
    ),
  );
  $("mute").addEventListener("click", () =>
    run(() => api("/playback/mute", "POST", { muted: !state.playback?.muted })),
  );
  $("volume").addEventListener("input", () => run(() => setVolume(false)));
  $("volume").addEventListener("change", () => run(() => setVolume(true)));
  // A wheel notch moves the volume by the volume step, as GTK's slider does.
  $("volume").addEventListener("wheel", (event) => {
    if (!event.deltaY || $("volume").disabled) return;
    event.preventDefault();
    stepVolume(-Math.sign(event.deltaY));
  }, { passive: false });
  $("volume").addEventListener("pointerdown", () => {
    volumeEditing = true;
  });
  for (const event of ["pointerup", "pointercancel", "blur"])
    $("volume").addEventListener(event, () => {
      volumeEditing = false;
    });
  $("current-favorite").addEventListener("click", () => {
    const track = state.playback?.current?.track;
    if (track) run(() => setFavorite(track));
  });
  $("seek").addEventListener("input", () => {
    seeking = true;
    seekPreview = Number($("seek").value);
    updatePosition();
    $("position").textContent = time(Number($("seek").value));
  });
  $("seek").addEventListener("change", () => {
    const position = Number($("seek").value);
    seeking = false;
    run(() => seek(position));
  });
  $("seek").addEventListener("blur", () => {
    if (seeking) seekPreview = null;
    seeking = false;
    updatePosition();
  });
  $("seek").addEventListener("pointercancel", () => {
    seeking = false;
    seekPreview = null;
    updatePosition();
  });
  setInterval(() => {
    if (!document.hidden) updatePosition();
  }, 200);
  initSleepTimer();
  // The bar's button and the first run's switch.
  for (const [id, event] of [["auto-dj", "click"], ["welcome-auto-dj", "change"]])
    $(id).addEventListener(event, () => run(() => api("/playback/auto-dj", "POST", {})));
}

// The sleep timer runs in the player; the page shows it as GTK's popover does and counts the
// time left down between updates.
let sleepTimer = null;

function sleepTimerKind() {
  return document.querySelector('input[name="sleep-timer-kind"]:checked').value;
}

function sleepCountdown(milliseconds) {
  const total = Math.ceil(Math.max(0, milliseconds) / 1000);
  const [hours, minutes, seconds] = [Math.floor(total / 3600), Math.floor(total / 60) % 60, total % 60];
  const pad = (value) => String(value).padStart(2, "0");
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`;
}

function sendSleepTimer(body) {
  run(() => api("/playback/sleep-timer", "POST", body));
}

function showSleepPresets() {
  const kind = sleepTimerKind();
  const values = $("sleep-timer").dataset[kind].split(",").map(Number);
  $("sleep-timer-presets").replaceChildren(
    ...values.map((value) => {
      const label = kind === "minutes" ? tr("{minutes} min", { minutes: value }) : value === 1 ? tr("End of this track") : String(value);
      const preset = el("button", "", label);
      preset.type = "button";
      preset.classList.toggle("wide", kind === "tracks" && value === 1);
      preset.dataset.value = value;
      // A preset fills the value; Start starts it.
      preset.addEventListener("click", () => {
        $("sleep-timer-value").value = value;
        highlightSleepPreset();
      });
      return preset;
    }),
  );
  $("sleep-timer-value").max = $("sleep-timer").dataset[kind === "minutes" ? "mostMinutes" : "mostTracks"];
  // The running timer's value, or 30 minutes or the end of this track.
  $("sleep-timer-value").value = sleepTimer?.kind === kind ? sleepTimer.value : kind === "minutes" ? 30 : 1;
  $("sleep-timer-value-label").textContent = kind === "minutes" ? tr("Minutes") : tr("Tracks");
  $("sleep-timer-finish").hidden = kind !== "minutes";
  highlightSleepPreset();
}

function highlightSleepPreset() {
  const value = Math.round(Number($("sleep-timer-value").value));
  for (const preset of $("sleep-timer-presets").children)
    preset.setAttribute("aria-pressed", String(Number(preset.dataset.value) === value));
}

function startSleepTimer(kind, value) {
  $("sleep-timer").hidePopover();
  sendSleepTimer({
    action: "start",
    kind,
    value,
    finish_track: kind === "minutes" && $("sleep-timer-finish-track").checked,
  });
}

function tickSleepTimer() {
  if (!sleepTimer) return;
  const timed = sleepTimer.remaining_ms != null && (sleepTimer.kind === "minutes" || sleepTimer.tracks_left <= 1);
  const left = timed ? sleepCountdown(sleepTimer.remaining_ms - (performance.now() - sleepTimer.receivedAt)) : null;
  $("sleep-timer-countdown").textContent = left ?? sleepTimer.countdown;
  $("sleep-timer-short").textContent = left ?? sleepTimer.short;
}

function showSleepTimer(timer) {
  const kindChanged = sleepTimer?.kind !== timer?.kind || sleepTimer?.value !== timer?.value;
  sleepTimer = timer && { ...timer, receivedAt: performance.now() };
  $("sleep-timer-button").classList.toggle("running", !!timer);
  $("sleep-timer-short").hidden = !timer;
  $("sleep-timer-running").hidden = !timer;
  $("sleep-timer-title").hidden = !!timer;
  if (timer) {
    $("sleep-timer-caption").textContent = timer.caption;
    $("sleep-timer-caption").hidden = !timer.caption;
    $("sleep-timer-extend").textContent = timer.extend;
    $("sleep-timer-finish-track").checked = timer.finish_track;
  }
  const label = timer?.caption ? `${tr("Sleep timer")}\n${timer.caption}` : tr("Sleep timer");
  $("sleep-timer-button").title = label;
  if (kindChanged) {
    if (timer) document.querySelector(`input[name="sleep-timer-kind"][value="${timer.kind}"]`).checked = true;
    showSleepPresets();
  }
  tickSleepTimer();
}

function initSleepTimer() {
  // Opening shows the running timer's kind.
  $("sleep-timer").addEventListener("beforetoggle", (event) => {
    if (event.newState !== "open") return;
    if (sleepTimer) document.querySelector(`input[name="sleep-timer-kind"][value="${sleepTimer.kind}"]`).checked = true;
    showSleepPresets();
  });
  for (const input of document.querySelectorAll('input[name="sleep-timer-kind"]')) input.addEventListener("change", showSleepPresets);
  $("sleep-timer-value").addEventListener("input", highlightSleepPreset);
  $("sleep-timer-start").addEventListener("click", () => {
    const value = Math.round(Number($("sleep-timer-value").value));
    if (value >= 1) startSleepTimer(sleepTimerKind(), value);
  });
  $("sleep-timer-extend").addEventListener("click", () => sendSleepTimer({ action: "extend" }));
  $("sleep-timer-off").addEventListener("click", () => {
    $("sleep-timer").hidePopover();
    sendSleepTimer({ action: "off" });
  });
  $("sleep-timer-finish-track").addEventListener("change", () => {
    if (sleepTimer?.kind === "minutes") sendSleepTimer({ action: "finish_track", enabled: $("sleep-timer-finish-track").checked });
  });
  setInterval(() => {
    if (!document.hidden) tickSleepTimer();
  }, 1000);
  showSleepPresets();
}

export {
  activeLyricsLine,
  coverRequest,
  currentPosition,
  hideLyricsStage,
  lyricsKeyNow,
  lyricsOffsetNow,
  previewLyricsDisplay,
  restoreLyricsOffset,
  seek,
  setLyricsOffset,
  stepVolume,
  showDictionary,
  showLyrics,
  showLyricsStage,
  showModes,
  showPlayback,
  init,
};
