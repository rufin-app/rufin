import { tr } from "./ui.js";
import { $, el, icon, openPopup, run, setIcon } from "./ui.js";
import { api, state } from "./connection.js";
import {
  activeLyricsLine,
  currentPosition,
  lyricsKeyNow,
  lyricsOffsetNow,
  restoreLyricsOffset,
  seek,
  setLyricsOffset,
} from "./player.js";
import { showSettings } from "./preferences.js";

// The lyrics editor, as GTK's Edit Lyrics: the LRC text with the offset, or the lines' timing
// over the song's waveform. Core keeps the edit; every change comes back as the lyrics.
const ZOOM_SECONDS = [5, 10, 20, 40];
const WAVE_BAR = 3;
const WAVE_GAP = 2;
const PLAYING = ["playing", "resolving", "buffering"];

let lyrics = null;
let waveform = null;
// The editor while it is open: the media it edits, what Cancel restores, and the timing view's
// choices.
let edit = null;
// A Cancel on its way to core, which a new edit waits for.
let ending = null;

const dialog = () => $("lyrics-edit-dialog");
const timing = () => edit?.view === "timing";
const lines = () => lyrics?.document?.lines || [];

// The playhead's time, as `lyrics_time_text` writes lyrics times.
const clockText = (millis) => {
  const total = Math.max(0, Math.round(millis));
  const pad = (value) => String(value).padStart(2, "0");
  return `${pad(Math.floor(total / 60000))}:${pad(Math.floor(total / 1000) % 60)}.${pad(Math.floor(total / 10) % 100)}`;
};

const position = () => edit?.drag?.seek ?? currentPosition();
// Lyrics time at the playhead: the offsets shift the lines, not the song.
const lyricsShift = () => (lyrics?.document?.offset_millis || 0) + lyricsOffsetNow();

async function openLyricsEditor() {
  if (!lyrics?.document || edit) return;
  await ending;
  const opened = await api("/lyrics/edit", "POST", { offset_millis: lyricsOffsetNow() });
  edit = {
    media: lyrics.media_uri,
    offset: lyricsOffsetNow(),
    key: lyricsKeyNow(),
    view: "timing",
    // The text core has, which the Text view sends again only once it changed.
    sent: opened.text,
    selected: null,
    words: null,
    typing: null,
    zoom: 1,
    drag: null,
    shown: null,
    frame: null,
    saved: false,
  };
  setText(opened.text);
  document.querySelector('input[name="lyrics-edit-view"][value="timing"]').checked = true;
  showView();
  dialog().showModal();
  run(showSettings);
}

// Sends the Text view's text, when it changed since core last had it.
async function sendText() {
  const text = $("lyrics-edit-textarea").value;
  if (text === edit.sent) return;
  await api("/lyrics/edit/text", "POST", { text });
  edit.sent = text;
}

function showView() {
  const view = document.querySelector('input[name="lyrics-edit-view"]:checked').value;
  edit.view = view;
  $("lyrics-edit-text").hidden = view !== "text";
  $("lyrics-edit-timing").hidden = view !== "timing";
  if (view === "text" && lyrics?.editing) {
    setText(lyrics.editing.text);
    edit.sent = lyrics.editing.text;
  }
  showSave();
  renderLines();
  follow();
}

// The Text view's text, its times drawn behind it stepping back from the words.
function setText(text) {
  $("lyrics-edit-textarea").value = text;
  showText();
}

function showText() {
  const text = $("lyrics-edit-textarea").value;
  const highlight = $("lyrics-edit-highlight");
  highlight.replaceChildren();
  for (const part of text.split(/(\[[^\]\n]*\]?|<[^>\n]*>?)/)) {
    if (!part) continue;
    highlight.append(part.startsWith("[") ? el("span", "time", part) : part.startsWith("<") ? el("span", "word", part) : part);
  }
  // A last empty line still takes its height.
  highlight.append("\n");
  highlight.scrollTop = $("lyrics-edit-textarea").scrollTop;
  clearTimeout(edit.counting);
  edit.counting = setTimeout(() => run(async () => {
    const { untimed } = await api("/lyrics/untimed", "POST", { text });
    const foot = $("lyrics-edit-text-untimed");
    foot.hidden = untimed === 0;
    foot.textContent = tr("{n} lines have no time yet", { n: untimed });
  }), 250);
}

// The offset moves the Text view's times with it, as GTK's editor does.
// Each shift starts from the text the one before left, however fast the ruler moves.
function shiftEditText(delta_millis) {
  if (!edit) return;
  const shifting = edit;
  shifting.shifting = (shifting.shifting ?? Promise.resolve()).then(() => run(async () => {
    const text = $("lyrics-edit-textarea").value;
    const shifted = (await api("/lyrics/shift", "POST", { text, delta_millis })).text;
    if (edit === shifting) setText(shifted);
  }));
}

function showSave() {
  $("lyrics-edit-save").disabled = edit.view === "text" && !$("lyrics-edit-textarea").value.trim();
}

async function save() {
  if (edit.view === "text") await sendText();
  await api("/lyrics/edit/end", "POST", { save: true });
  edit.saved = true;
  close();
}

// The close event comes a task later; the editor is done at once, so it can open again.
function close() {
  dialog().close();
  closed();
}

// Closing without Save puts the lyrics and their offset back.
function closed() {
  // A close event that comes after the editor opened again is not about it.
  if (!edit || dialog().open) return;
  const { saved, offset, key } = edit;
  cancelAnimationFrame(edit.frame);
  edit = null;
  for (const popover of dialog().querySelectorAll(":popover-open")) popover.hidePopover();
  if (saved) return;
  ending = run(() => api("/lyrics/edit/end", "POST", { save: false }));
  restoreLyricsOffset(offset, key);
}

// The lyrics as core publishes them; while the editor is open, its edit.
function showLyricsEdit(value) {
  $("lyrics-edit").hidden = !value.document || !value.writable;
  // Another track took over: the edit went with its lyrics.
  if (edit && state.currentMediaUri !== edit.media) {
    edit.saved = true;
    close();
  }
  // The same track played again keeps the edit, its lyrics coming back after a moment without.
  if (edit && !value.document) return;
  lyrics = value;
  if (!edit) return;
  $("lyrics-edit-undo").disabled = !value.editing?.can_undo;
  $("lyrics-edit-redo").disabled = !value.editing?.can_redo;
  if (edit.words != null && !lines()[edit.words]) edit.words = null;
  renderLines();
}

function showWaveform(value) {
  waveform = value;
}

// The waveform of what plays, when it is the one core has.
function currentAmplitudes() {
  return waveform && waveform.media_uri === state.currentMediaUri && waveform.run === state.currentRun
    ? waveform.amplitudes
    : null;
}

// The words of a line as word timing goes through them, with the one being sung and the end of
// those sung so far.
function sungWords(line, at) {
  const words = line.words || [];
  let now = -1;
  for (const [index, word] of words.entries()) if (word.start_millis != null && word.start_millis <= at) now = index;
  return { words, now, end: now >= 0 ? words[now].end : 0 };
}

function renderLines() {
  if (!timing()) return;
  const all = lines();
  const editing = lyrics?.editing;
  const at = position() + lyricsShift();
  const active = activeLyricsLine(all, at);
  const tools = edit.selected ?? (active >= 0 ? active : null);
  edit.shown = { active, sung: active >= 0 ? sungWords(all[active], at).now : -1 };
  const rows = [];
  let untimed = 0;
  for (const [index, line] of all.entries()) {
    if (!line.text.trim()) continue;
    if (line.start_millis == null) untimed++;
    const row = el("div", "lyrics-edit-row");
    row.role = "listitem";
    row.dataset.line = index;
    row.classList.toggle("active", index === active);
    row.classList.toggle("next", index === editing?.next_line);
    row.classList.toggle("selected", index === edit.selected);
    row.addEventListener("click", (event) => {
      if (event.target.closest("button, input")) return;
      edit.selected = edit.selected === index ? null : index;
      renderLines();
    });
    row.append(timeChip(index, line));
    const body = el("div", "lyrics-edit-body");
    const text = el("div", "lyrics-edit-line");
    const base = line.cue_lines[0]?.text ?? line.text;
    const sung = index === active ? sungWords(line, at) : null;
    if (sung?.end) text.append(el("span", "lit", base.slice(0, sung.end)), base.slice(sung.end));
    else text.textContent = base;
    body.append(text);
    if (index === edit.words) {
      const words = el("div", "lyrics-edit-words");
      const { now } = sung ?? sungWords(line, at);
      for (const [wordIndex, word] of (line.words || []).entries()) {
        const chip = el("span", "lyrics-edit-word", word.text);
        chip.classList.toggle("done", word.start_millis != null && wordIndex < now);
        chip.classList.toggle("now", index === active && wordIndex === now);
        chip.append(el("em", "", word.time_text ?? "--:--.--"));
        words.append(chip);
      }
      body.append(words);
    }
    row.append(body);
    if (index === editing?.next_line) row.append(el("span", "lyrics-edit-next", tr("Next")));
    const toolbox = el("div", "lyrics-edit-tools");
    if (index === tools) {
      const words = toolButton(tr("Words"), "rufin-rich-text-symbolic", () => {
        edit.words = edit.words === index ? null : index;
        renderLines();
      });
      words.setAttribute("aria-pressed", String(edit.words === index));
      const clear = toolButton(tr("Clear the time"), "rufin-edit-clear-symbolic", () =>
        api("/lyrics/edit/line-start", "POST", { line: index }));
      clear.disabled = line.start_millis == null;
      toolbox.append(words, clear);
    }
    row.append(toolbox);
    rows.push(row);
  }
  const list = $("lyrics-edit-lines");
  const scroll = list.scrollTop;
  list.replaceChildren(...rows);
  list.scrollTop = scroll;
  edit.typing?.input.focus();
  $("lyrics-edit-untimed").hidden = untimed === 0;
  $("lyrics-edit-untimed").textContent = tr("{n} lines have no time yet", { n: untimed });
  // What to do next, for what the editor shows now.
  $("lyrics-edit-tip").textContent = edit.words != null
    ? tr("Press Time word as each word starts; a word ends where the next one starts")
    : all.every((line) => line.start_millis == null)
      ? tr("Play the song and press Time line as the line marked Next starts")
      : tr("Drag a marker on the waveform to move its line, or pick a line to time it word by word");
  $("lyrics-edit-time").lastElementChild.textContent = edit.words != null ? tr("Time word") : tr("Time line");
  renderMarkers();
  const target = editing?.next_line ?? active;
  if (target !== edit.scrolled && target >= 0) {
    edit.scrolled = target;
    scrollTo(target);
  }
}

function toolButton(label, name, action) {
  const node = el("button", "icon-button");
  node.type = "button";
  node.title = label;
  node.setAttribute("aria-label", label);
  node.append(icon(name));
  node.addEventListener("click", () => run(action));
  return node;
}

// A line's time; clicked, it takes a typed time, and an emptied one clears it.
function timeChip(index, line) {
  if (edit.typing?.line === index) return edit.typing.input;
  const chip = el("button", "lyrics-edit-chip", line.time_text ?? "--:--.--");
  chip.type = "button";
  chip.classList.toggle("untimed", line.time_text == null);
  chip.addEventListener("click", () => {
    const input = el("input", "lyrics-edit-chip");
    input.value = line.time_text ?? "";
    input.placeholder = "--:--.--";
    input.setAttribute("aria-label", line.text);
    const original = input.value;
    const finish = () => {
      if (edit?.typing?.input !== input) return;
      edit.typing = null;
      renderLines();
    };
    const commit = async () => {
      if (input.value.trim() === original) return finish();
      try {
        await api("/lyrics/edit/line-start", "POST", { line: index, time: input.value });
        finish();
      } catch {
        input.setAttribute("aria-invalid", "true");
        input.focus();
      }
    };
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        void commit();
      } else if (event.key === "Escape") {
        event.preventDefault();
        finish();
      }
    });
    input.addEventListener("input", () => input.removeAttribute("aria-invalid"));
    input.addEventListener("blur", () => {
      if (!input.hasAttribute("aria-invalid")) void commit();
    });
    edit.typing = { line: index, input };
    renderLines();
    input.select();
  });
  return chip;
}

function scrollTo(line) {
  const list = $("lyrics-edit-lines");
  const row = list.querySelector(`[data-line="${line}"]`);
  if (!row) return;
  list.scrollTo({
    top: list.scrollTop + row.getBoundingClientRect().top - list.getBoundingClientRect().top - list.clientHeight / 2 + row.offsetHeight / 2,
    behavior: "smooth",
  });
}

// Each timed line is a marker on the waveform, labelled with its text.
function renderMarkers() {
  const markers = [];
  for (const [index, line] of lines().entries()) {
    if (line.start_millis == null || !line.text.trim()) continue;
    const marker = el("span", "lyrics-edit-marker");
    marker.append(el("span", "", line.text));
    marker.dataset.line = index;
    marker.dataset.start = line.start_millis;
    markers.push(marker);
  }
  $("lyrics-edit-markers").replaceChildren(...markers);
  drawWave();
}

const span = () => ZOOM_SECONDS[edit.zoom] * 1000;

function drawWave() {
  const wave = $("lyrics-edit-wave");
  const canvas = wave.querySelector("canvas");
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const ratio = devicePixelRatio || 1;
  if (canvas.width !== Math.round(width * ratio) || canvas.height !== Math.round(height * ratio)) {
    canvas.width = Math.round(width * ratio);
    canvas.height = Math.round(height * ratio);
  }
  const context = canvas.getContext("2d");
  context.setTransform(ratio, 0, 0, ratio, 0, 0);
  context.clearRect(0, 0, width, height);
  context.fillStyle = getComputedStyle(canvas).color;
  const now = position();
  const shown = span();
  const amplitudes = currentAmplitudes();
  const duration = state.playback?.duration_ms || 0;
  const top = 26;
  const room = Math.max(4, height - top - 8);
  const step = ((WAVE_BAR + WAVE_GAP) / width) * shown;
  const x = (time) => width / 2 + ((time - now) / shown) * width;
  for (let bar = Math.floor((now - shown / 2) / step); bar * step <= now + shown / 2; bar++) {
    const time = bar * step;
    if (time < 0 || (duration && time > duration)) continue;
    const index = amplitudes?.length && duration ? Math.floor((time / duration) * amplitudes.length) : -1;
    const level = index >= 0 && index < amplitudes.length ? amplitudes[index] : 0;
    const barHeight = Math.max(2, level * room);
    context.globalAlpha = time <= now ? 0.6 : 0.35;
    context.beginPath();
    context.roundRect(x(time) - WAVE_BAR / 2, top + (room - barHeight) / 2, WAVE_BAR, barHeight, 1);
    context.fill();
  }
  const shift = lyricsShift();
  const active = edit.shown?.active ?? -1;
  const placed = [...$("lyrics-edit-markers").children].map((marker) => {
    const line = Number(marker.dataset.line);
    const start = edit.drag?.line === line ? edit.drag.start + edit.drag.moved : Number(marker.dataset.start);
    return { marker, line, left: x(start - shift) };
  }).sort((a, b) => a.left - b.left);
  // Each label is as wide as the gap to the next marker allows, as GTK draws them.
  for (const [position, { marker, line, left }] of placed.entries()) {
    const room = Math.min(160, (placed[position + 1]?.left ?? Infinity) - left - 3);
    marker.hidden = left < -width || left > width;
    marker.style.left = `${left}px`;
    marker.style.setProperty("--room", `${room}px`);
    marker.classList.toggle("bare", room < 28);
    marker.classList.toggle("cur", line === active);
  }
  $("lyrics-edit-clock").textContent = clockText(now);
}

// While the timing view shows, the playhead, the playing line and its words follow playback.
function follow() {
  cancelAnimationFrame(edit.frame);
  if (!timing()) return;
  edit.frame = requestAnimationFrame(() => {
    if (!timing()) return;
    const all = lines();
    const at = position() + lyricsShift();
    const active = activeLyricsLine(all, at);
    const sung = active >= 0 ? sungWords(all[active], at).now : -1;
    if (active !== edit.shown?.active || sung !== edit.shown?.sung) renderLines();
    else drawWave();
    const playing = PLAYING.includes(state.playback?.state);
    const play = $("lyrics-edit-play");
    setIcon(play.firstElementChild, playing ? "rufin-media-playback-pause-symbolic" : "rufin-media-playback-start-symbolic");
    play.title = playing ? tr("Pause") : tr("Play");
    play.setAttribute("aria-label", play.title);
    const rate = dialog().querySelector('[name="lyrics-edit-rate"]:checked');
    $("lyrics-edit-speed").textContent = `${rate?.value ?? 1}×`;
    follow();
  });
}

// The big button: the next word of the line whose words are timed, else the next line.
function timeNext() {
  const position_millis = Math.round(currentPosition());
  return edit.words != null
    ? api("/lyrics/edit/time-word", "POST", { line: edit.words, position_millis })
    : api("/lyrics/edit/time-line", "POST", { line: null, position_millis });
}

const playPause = () => api(`/playback/${PLAYING.includes(state.playback?.state) ? "pause" : "play"}`, "POST", {});

function skip(delta) {
  const duration = state.playback?.duration_ms || Infinity;
  return seek(Math.round(Math.min(duration, Math.max(0, currentPosition() + delta))));
}

// Dragging a marker moves its line; dragging anywhere else moves the song under the playhead,
// and a click seeks to where it points.
function initWave() {
  const wave = $("lyrics-edit-wave");
  wave.addEventListener("pointerdown", (event) => {
    if (!edit || event.button !== 0 || event.target.closest("button")) return;
    const marker = event.target.closest(".lyrics-edit-marker");
    edit.drag = marker
      ? { x: event.clientX, line: Number(marker.dataset.line), start: Number(marker.dataset.start), moved: 0 }
      : { x: event.clientX, from: currentPosition(), seek: null };
    wave.setPointerCapture(event.pointerId);
  });
  wave.addEventListener("pointermove", (event) => {
    const drag = edit?.drag;
    if (!drag) return;
    const millis = ((event.clientX - drag.x) / wave.clientWidth) * span();
    if (drag.line != null) drag.moved = Math.max(-drag.start, millis);
    else if (Math.abs(event.clientX - drag.x) > 3 || drag.seek != null) drag.seek = Math.max(0, drag.from - millis);
    drawWave();
  });
  const end = (event, cancelled) => {
    const drag = edit?.drag;
    if (!drag) return;
    edit.drag = null;
    if (cancelled) return drawWave();
    if (drag.line != null) {
      if (drag.moved) run(() => api("/lyrics/edit/line-start", "POST", { line: drag.line, millis: Math.round(drag.start + drag.moved) }));
      else drawWave();
    } else {
      const rect = wave.getBoundingClientRect();
      const target = drag.seek ?? drag.from + ((event.clientX - rect.left - rect.width / 2) / rect.width) * span();
      run(() => seek(Math.round(Math.max(0, Math.min(state.playback?.duration_ms || Infinity, target)))));
    }
  };
  wave.addEventListener("pointerup", (event) => end(event, false));
  wave.addEventListener("pointercancel", (event) => end(event, true));
  const zoom = (by) => {
    edit.zoom = Math.max(0, Math.min(ZOOM_SECONDS.length - 1, edit.zoom + by));
    $("lyrics-edit-zoom-out").disabled = edit.zoom === ZOOM_SECONDS.length - 1;
    $("lyrics-edit-zoom-in").disabled = edit.zoom === 0;
    drawWave();
  };
  $("lyrics-edit-zoom-out").addEventListener("click", () => zoom(1));
  $("lyrics-edit-zoom-in").addEventListener("click", () => zoom(-1));
}

function initLyricsEditor() {
  $("lyrics-edit").addEventListener("click", () => run(openLyricsEditor));
  $("lyrics-edit-cancel").addEventListener("click", close);
  $("lyrics-edit-save").addEventListener("click", () => run(save));
  dialog().addEventListener("close", closed);
  for (const input of document.querySelectorAll('input[name="lyrics-edit-view"]'))
    input.addEventListener("change", () => run(async () => {
      if (input.value === "timing") await sendText();
      showView();
    }));
  $("lyrics-edit-textarea").addEventListener("input", () => {
    showSave();
    showText();
  });
  $("lyrics-edit-textarea").addEventListener("scroll", (event) => {
    $("lyrics-edit-highlight").scrollTop = event.target.scrollTop;
  });
  // The offset moves the lyrics pane's lines while the text is edited, as GTK's editor does;
  // its ruler is the pane's.
  $("lyrics-edit-offset-reset").addEventListener("click", () => setLyricsOffset(0));
  $("lyrics-edit-offset").addEventListener("change", (event) => {
    const millis = Number.parseInt(event.target.value.replace(/ms\s*$/i, "").trim(), 10);
    setLyricsOffset(Number.isFinite(millis) ? millis : lyricsOffsetNow());
  });
  initWave();
  $("lyrics-edit-back").addEventListener("click", () => run(() => skip(-2000)));
  $("lyrics-edit-forward").addEventListener("click", () => run(() => skip(2000)));
  $("lyrics-edit-play").addEventListener("click", () => run(playPause));
  $("lyrics-edit-time").addEventListener("click", () => run(timeNext));
  $("lyrics-edit-undo").addEventListener("click", () => run(() => api("/lyrics/edit/undo", "POST")));
  $("lyrics-edit-redo").addEventListener("click", () => run(() => api("/lyrics/edit/redo", "POST")));
  for (const [anchor, popup] of [["lyrics-edit-speed", "lyrics-edit-speed-popover"], ["lyrics-edit-keys", "lyrics-edit-keys-popover"]]) {
    $(anchor).removeAttribute("popovertarget");
    $(anchor).addEventListener("click", () => {
      if ($(popup).matches(":popover-open")) $(popup).hidePopover();
      else openPopup($(popup), $(anchor), "center");
    });
  }
  // The timing view's keys, wherever the focus is but a field.
  dialog().addEventListener("keydown", (event) => {
    if (!timing() || event.defaultPrevented || event.target.closest("input, textarea")) return;
    const key = event.key.toLowerCase();
    const control = event.ctrlKey || event.metaKey;
    const action =
      event.key === "Enter" && !control ? timeNext
        : event.key === " " && !control ? playPause
          : control && key === "z" && !event.shiftKey ? () => api("/lyrics/edit/undo", "POST")
            : control && ((key === "z" && event.shiftKey) || key === "y") ? () => api("/lyrics/edit/redo", "POST")
              : null;
    if (!action) return;
    event.preventDefault();
    run(action);
  });
  new ResizeObserver(() => edit && timing() && drawWave()).observe($("lyrics-edit-wave"));
}

export { initLyricsEditor, shiftEditText, showLyricsEdit, showWaveform };
