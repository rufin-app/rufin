import { api } from "./connection.js";
import { tr, notice, openPopup, setIcon } from "./ui.js";
import { set, setSensitive } from "./preferences.js";
import { showBitPerfect } from "./bit-perfect.js";
const $ = (id) => document.getElementById(`eq-${id}`);
let view, stream, sending, response, deferredView, clipTimer, nameAction, responseSending, signature = "", latestProfile = "", selected = 0;
const pending = new Map();
let writes = Promise.resolve();
const number = new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 });
const signed = (db) => `${db >= 0 ? "+" : ""}${db.toFixed(1)} dB`;
function element(tag, text) { const el = document.createElement(tag); if (text) el.textContent = text; return el; }
function mode() { return document.querySelector("#eq-mode input:checked").value; }
function checked(id, value) { $(id).checked = value; }
function value(id, next) { if (document.activeElement !== $(id)) $(id).value = next; }
function request(operation, extra = {}) {
  const payload = { operation, output: view.output, ...extra };
  const result = writes.then(() => api("/equalizer", "POST", payload));
  writes = result.catch(() => {});
  return result;
}
function report(error) { notice(error.message); }
function queue(type, data, key = type) {
  pending.set(`${view.output}:${key}:${data?.index ?? ""}`, { output: view.output, edit: { [type]: data } });
  if (!sending) sending = drain().finally(() => { sending = null; if (deferredView) { const next = deferredView; deferredView = null; render(next); } });
}
async function drain() {
  try { while (pending.size) { const [key, item] = pending.entries().next().value; pending.delete(key); await request("preview", item); } }
  catch (error) { pending.clear(); report(error); deferredView = await api("/equalizer"); throw error; }
}
async function flush() { while (sending) await sending; }
async function commit() { await flush(); await request("commit"); }
async function operation(name, extra) { const output = view.output; await flush(); const result = await request(name, { output, ...extra }); await refreshPresets(); render(await api("/equalizer")); return result; }
// Preamp, bass, treble and balance: a slider and a field, with Reset while away from 0, as GTK's entries.
const tones = [["preamp", "Preamp"], ["bass", "Bass"], ["treble", "Treble"], ["balance", "Balance"]];
function showResets() { for (const [id] of tones.slice(1)) $(`${id}-reset`).style.visibility = Number($(id).value) === 0 ? "hidden" : ""; }
function action(fn) { return () => Promise.resolve().then(fn).catch(report); }
// The one equalizer body sits in its dialog (Preferences), on the playback settings popover's page,
// or in the fullscreen player as one of its views.
function shown() {
  const body = $("body"), player = document.getElementById("fullscreen-player");
  return body.closest("dialog")?.open || (body.closest("[popover]")?.matches(":popover-open") && !body.parentElement.hidden) ||
    (!!body.closest("#fullscreen-equalizer") && !player.hidden && player.dataset.view === "equalizer");
}
let enter = () => {}, exit = () => {};
// Shows the equalizer in `node`, the fullscreen player's view, and lets go of it again.
export function host(node) { if ($("body").parentElement !== node) node.append($("body")); enter(); }
export function leave(node) { if ($("body").parentElement === node) exit(); }
function watch() {
  stream?.close();
  if (!shown()) return;
  stream = new EventSource(`/api/equalizer/events?meter=true&spectrum=${$("spectrum").checked}`);
  stream.addEventListener("equalizer", event => render(JSON.parse(event.data)));
}
// This host's audio devices, as GTK's Audio output: System default, the devices, and a chosen
// device that is away. While casting the bar's picker is insensitive and the equalizer names the receiver.
// The Equalizer row names the preset that plays, or Off, as GTK's.
async function showEqualizerState() {
  const { enabled, name } = await api("/equalizer");
  document.getElementById("playback-equalizer-state").textContent = enabled ? tr(name) : tr("Off");
}
// A host that lists no devices, as Android whose system routes the sound, shows no picker.
export async function showOutputs() {
  const outputs = await api("/playback/outputs");
  const { devices, selected, casting, processing_off } = outputs;
  const choice = devices.length > 0 || selected !== null;
  const options = [[null, tr("System default")], ...devices.map(device => [device.id, device.name])];
  if (!options.some(([id]) => id === selected)) options.push([selected, tr("Unavailable output")]);
  for (const select of document.querySelectorAll("select.audio-output")) {
    select.replaceChildren(...options.map(([id, name]) => Object.assign(element("option", name), { value: JSON.stringify(id) })));
    select.value = JSON.stringify(selected); select.title = select.selectedOptions[0]?.textContent ?? "";
    select.disabled = !!casting;
  }
  const output = document.querySelector("#playback-settings-main select.audio-output").parentElement;
  output.hidden = !choice;
  setSensitive(output, !casting);
  showBitPerfect(outputs);
  // A cast receiver plays each track itself: the crossfade rows are off while casting.
  setSensitive(document.getElementById("playback-transition"), !casting);
  // Casting or a bit-perfect output leaves speed and pitch off and says why; the equalizer
  // applies to a receiver too.
  const bypassed = casting ? null : processing_off;
  const note = document.getElementById("playback-processing-off");
  const off = bypassed ?? (casting ? note.dataset.casting : null);
  note.hidden = !off;
  note.textContent = off ?? "";
  setSensitive(document.getElementById("playback-processing"), !off);
  const equalizer = document.getElementById("playback-equalizer");
  equalizer.classList.toggle("insensitive", !!bypassed);
  equalizer.disabled = !!bypassed;
  $("output").hidden = !!casting || !choice; $("output-name").hidden = !casting; $("output-name").textContent = casting ?? "";
}
// Custom first, then the presets, as GTK's Saved preset row; a changed preset's name ends in " *".
let presets = [];
async function refreshPresets() { presets = await api("/equalizer/presets"); showPresets(); fillPresets(); }
function showPresets() {
  if (document.activeElement === $("preset")) return;
  const title = (p) => (p.builtin ? tr(p.name) : p.name) + (view?.modified && view.preset_id === p.id ? " *" : "");
  $("preset").replaceChildren(Object.assign(element("option", tr("Custom")), { value: "" }), ...presets.map(p => Object.assign(element("option", title(p)), { value: p.id })));
  if (view) $("preset").value = view.preset_id || "";
}
function render(next) {
  if (!shown()) return;
  const busy = document.activeElement?.closest("#eq-body") && (pending.size || sending);
  if (busy && view && view.output === next.output) { deferredView = next; view.peak_db = next.peak_db; view.spectrum_db = next.spectrum_db; showPeak(); draw(); return; }
  const previous = view;
  view = next;
  if (previous && previous.cast !== view.cast) void showOutputs().catch(report);
  const profile = view.profile;
  checked("enabled", view.enabled); checked("auto", profile.automatic_preamp); checked("crossfeed", view.crossfeed); checked("mono", view.mono); checked("assigned", view.assigned);
  if (!previous || previous.preset_id !== view.preset_id || previous.name !== view.name || previous.modified !== view.modified) showPresets();
  value("layout", profile.layout);
  for (const id of ["preamp", "parametric-preamp"]) value(id, profile.manual_preamp_db);
  value("preamp-scale", profile.manual_preamp_db);
  for (const [id, current] of [["bass", profile.bass_db], ["treble", profile.treble_db], ["balance", view.balance]]) { value(id, current); value(`${id}-scale`, current); }
  showResets();
  $("headroom").textContent = signed(view.enabled && profile.automatic_preamp ? view.preamp_db : 0);
  $("output-gain").textContent = signed(view.enabled ? view.preamp_db : 0);
  const available = !view.unavailable;
  $("unavailable").hidden = available; $("unavailable").textContent = view.unavailable ?? "";
  // The output stays choosable, as GTK's.
  for (const control of document.querySelectorAll("#eq-body :is(input, select:not(.audio-output), .eq-actions button, #eq-editor button, #eq-cast button)")) control.disabled = !available;
  const saved = !!view.preset_id && !view.preset_builtin;
  $("save").disabled ||= !(view.modified || !view.preset_id);
  $("cast").hidden = !view.cast; value("cast-format", view.cast_format); $("apply").disabled ||= !view.pending;
  $("spectrum").disabled = view.cast || !available;
  $("add").disabled = !available || profile.bands.length >= 64;
  $("error").hidden = !view.error; $("error").textContent = view.error || "";
  $("autoeq-offer").hidden = !view.autoeq_offer; $("autoeq-device").textContent = view.autoeq_offer ? tr("For {device}", { device: view.autoeq_offer }) : "";
  showPeak();
  if (!previous || previous.profile.layout !== profile.layout) document.querySelector(`#eq-mode input[value="${profile.layout === "Parametric" ? "parametric" : "graphic"}"]`).checked = true;
  const nextSignature = `${mode()}:${JSON.stringify(profile.bands.map(b => [b.frequency_hz, b.kind, Object.keys(b.width)[0]]))}`;
  if (signature !== nextSignature) { signature = nextSignature; buildBands(); }
  // Pass, notch and all-pass filters have no gain.
  for (const gain of document.querySelectorAll('#eq-filters input[data-field="gain"]')) gain.disabled = !available || !["Peak", "LowShelf", "HighShelf"].includes(profile.bands[gain.dataset.eqBand]?.kind);
  selected = Math.min(selected, Math.max(0, profile.bands.length - 1));
  value("band-picker", selected); value("band-gain", profile.bands[selected]?.gain_db ?? 0);
  for (const input of document.querySelectorAll("[data-eq-band]")) {
    const b = profile.bands[Number(input.dataset.eqBand)]; if (document.activeElement === input && input.type === "number") continue;
    if (input.dataset.field === "gain") { input.value = b.gain_db; if (input.type === "range") input.title = `${number.format(b.frequency_hz)} Hz: ${b.gain_db >= 0 ? "+" : ""}${number.format(b.gain_db)} dB`; }
    if (input.dataset.field === "frequency") input.value = b.frequency_hz;
    if (input.dataset.field === "width") input.value = Object.values(b.width)[0].value;
    if (input.dataset.field === "enabled") input.checked = b.enabled;
    if (input.dataset.field === "kind") input.value = b.kind;
    if (input.dataset.field === "unit") input.value = Object.keys(b.width)[0];
    if (input.dataset.field === "inactive") input.hidden = !view.sample_rate || b.frequency_hz < view.sample_rate / 2;
  }
  draw();
  const stamp = JSON.stringify([view.output, view.enabled, view.sample_rate, profile]);
  if (stamp !== latestProfile) { latestProfile = stamp; void loadResponse(stamp).catch(report); }
}
// Sample peak, or Encoding peak while casting; Clipping shows for a second after a peak at 0 dBFS.
function showPeak() {
  const title = $("peak-title");
  title.dataset.local ??= title.textContent;
  title.textContent = view.cast ? title.dataset.cast : title.dataset.local;
  $("peak").textContent = view.peak_db.map(db => `${db.toFixed(1)} dBFS`).join(" / ");
  if (view.peak_db.some(db => db >= 0)) {
    $("clip").hidden = false; clearTimeout(clipTimer);
    clipTimer = setTimeout(() => { $("clip").hidden = true; }, 1000);
  }
}
function bandInput(index, field) {
  const input = element("input"); Object.assign(input, { type: "number", step: "any" }); input.dataset.eqBand = index; input.dataset.field = field;
  return input;
}
function bindNumber(input, type, payload, reflect = () => {}) {
  const preview = () => {
    const value = input.valueAsNumber;
    if (!Number.isFinite(value) || (input.min !== "" && value < Number(input.min)) || (input.max !== "" && value > Number(input.max))) return;
    if ((type === "BandFrequency" || type === "BandWidth") && value <= 0) return;
    reflect(value); queue(type, payload(value)); draw();
  };
  input.addEventListener("input", preview);
  input.addEventListener("blur", action(commit));
  input.addEventListener("keydown", event => { if (event.key === "Enter") { preview(); void commit().catch(report); } });
}
function bindSlider(slider, type, payload, reflect) {
  slider.addEventListener("input", () => { const value = Number(slider.value); reflect(value); queue(type, payload(value)); draw(); });
  slider.addEventListener("change", action(commit));
}
const frequency = (hz) => (hz >= 1000 ? `${number.format(hz / 1000)}k` : number.format(hz));
function buildBands() {
  const parametric = mode() === "parametric", bands = view.profile.bands, dense = bands.length > 10;
  $("bands").replaceChildren(); $("filters").replaceChildren();
  $("bands").classList.toggle("dense", dense);
  for (const id of ["layout"]) $(id).hidden = parametric;
  $("band-value").hidden = parametric || !dense;
  $("add").hidden = !parametric; $("parametric-preamp-field").hidden = !parametric; $("filters").hidden = !parametric;
  $("preamp-column").hidden = parametric; $("bands").hidden = parametric;
  $("graph").style.minWidth = `${parametric ? 0 : bands.length * (dense ? 10 : 26)}px`;
  $("band-picker").replaceChildren(...bands.map((band, index) => Object.assign(element("option", `${number.format(band.frequency_hz)} Hz`), { value: index })));
  bands.forEach((band, index) => {
    if (!parametric) {
      const column = element("div"); column.className = "eq-band";
      const gain = bandInput(index, "gain"); gain.min = -24; gain.max = 12; gain.ariaLabel = tr("Gain"); gain.hidden = dense;
      const slider = bandInput(index, "gain"); Object.assign(slider, { type: "range", min: -24, max: 12, step: ".1" }); slider.ariaLabel = `${number.format(band.frequency_hz)} Hz`;
      const reflect = value => { view.profile.bands[index].gain_db = value; gain.value = value; slider.value = value; if (selected === index) $("band-gain").value = value; };
      bindSlider(slider, "BandGain", value => ({ index, value }), reflect);
      bindNumber(gain, "BandGain", value => ({ index, value }), reflect);
      slider.addEventListener("focus", () => selectBand(index));
      slider.addEventListener("pointerdown", () => selectBand(index));
      slider.addEventListener("dblclick", () => { reflect(0); queue("BandGain", { index, value: 0 }, `gain:${index}`); void commit().catch(report); });
      column.append(gain, slider); $("bands").append(column);
    } else {
      const row = element("div"); row.className = "eq-filter";
      const enabled = bandInput(index, "enabled"); enabled.type = "checkbox"; enabled.ariaLabel = tr("Band");
      enabled.addEventListener("change", action(async () => { queue("BandEnabled", { index, value: enabled.checked }); await commit(); }));
      const toggle = element("label"); toggle.className = "checkbox"; toggle.append(enabled, element("span", String(index + 1)));
      const kind = element("select"); kind.dataset.eqBand = index; kind.dataset.field = "kind"; kind.ariaLabel = tr("Filter type");
      for (const [id, name] of [["Peak", tr("Peak")], ["LowShelf", tr("Low shelf")], ["HighShelf", tr("High shelf")], ["LowPass", tr("Low pass")], ["HighPass", tr("High pass")], ["BandPass", tr("Band pass")], ["Notch", tr("Notch")], ["AllPass", tr("All pass")]]) kind.append(Object.assign(element("option", name), { value: id }));
      kind.addEventListener("change", action(async () => { queue("BandKind", { index, value: kind.value }); await commit(); }));
      const hz = bandInput(index, "frequency"); hz.min = 0; hz.title = hz.ariaLabel = tr("Frequency · Hz");
      const gain = bandInput(index, "gain"); gain.min = -24; gain.max = 12; gain.title = gain.ariaLabel = tr("Gain · dB");
      const unit = Object.keys(band.width)[0];
      const width = bandInput(index, "width"); width.min = 0; width.title = width.ariaLabel = tr("Width");
      for (const [input, type] of [[hz, "BandFrequency"], [gain, "BandGain"], [width, "BandWidth"]]) bindNumber(input, type, value => ({ index, value: type === "BandWidth" ? { [unit]: { value } } : value }));
      const units = element("select"); units.ariaLabel = tr("Width unit"); units.dataset.eqBand = index; units.dataset.field = "unit";
      for (const id of ["Q", "Hertz"]) units.append(Object.assign(element("option", id === "Q" ? tr("Q") : tr("Hz")), { value: id }));
      units.addEventListener("change", action(async () => { queue("BandWidthUnit", { index, q: units.value === "Q" }); await commit(); }));
      const inactive = element("span"); inactive.className = "icon"; inactive.dataset.eqBand = index; inactive.dataset.field = "inactive"; inactive.title = tr("Inactive at this sample rate"); setIcon(inactive, "rufin-dialog-information-symbolic");
      const remove = element("button"); remove.type = "button"; remove.className = "icon-button"; remove.title = remove.ariaLabel = tr("Remove band"); remove.append(Object.assign(element("span"), { className: "icon" })); setIcon(remove.firstElementChild, "rufin-list-remove-symbolic");
      remove.addEventListener("click", action(async () => { await flush(); queue("RemoveBand", { index }); await commit(); }));
      row.append(toggle, kind, hz, gain, width, units, inactive, remove); $("filters").append(row);
    }
  });
}
function selectBand(index) { selected = index; $("band-picker").value = index; value("band-gain", view.profile.bands[index]?.gain_db ?? 0); }
// The response curve shows when asked for, and always in the parametric editor, as GTK's.
const wantsResponse = () => $("response").checked || mode() === "parametric";
async function loadResponse() {
  if (responseSending || !wantsResponse() || !view) return;
  responseSending = true;
  try {
    while (shown() && wantsResponse()) {
      const stamp = latestProfile;
      const next = await api(`/equalizer/response?output=${encodeURIComponent(view.output)}`);
      if (stamp === latestProfile) { response = next; draw(); break; }
    }
  } finally { responseSending = false; }
}

// The plot sits under the band sliders: a slider starts below its 26 px gain field and 6 px gap, and
// its knob's centre stops 8 px inside either end, so 12 dB is 40 px down and the travel is 196 px.
const PLOT_TOP = 40, PLOT_HEIGHT = 196, AXIS = 28;
function draw() {
  if (!view) return;
  const svg = $("plot"), width = $("graph").clientWidth || 400, height = $("graph").clientHeight || 264;
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`); svg.replaceChildren();
  const node = (tag, attrs) => { const n = document.createElementNS("http://www.w3.org/2000/svg", tag); for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v); svg.append(n); return n; };
  const showResponse = wantsResponse() && view.enabled && response;
  const responseGains = showResponse ? response.gain_db.filter(Number.isFinite) : [];
  const low = Math.min(-24, ...responseGains), high = Math.max(12, ...responseGains);
  const y = gain => PLOT_TOP + (high - gain) / (high - low) * PLOT_HEIGHT;
  const knob = $("bands").classList.contains("dense") ? 10 : 16;
  for (const slider of document.querySelectorAll("#eq-bands input[type=range]")) {
    slider.style.height = `${y(-24) - y(12) + knob}px`;
    slider.style.marginTop = `${y(12) - knob / 2 - (PLOT_TOP - 8)}px`;
  }
  const parametric = mode() === "parametric", bands = view.profile.bands;
  const left = parametric ? AXIS : 0;
  for (const db of [...new Set([Math.ceil(high), 12, 0, -12, -24, Math.floor(low)])]) { node("line", { x1: left, x2: width, y1: y(db), y2: y(db), class: "eq-grid" }); if (parametric) node("text", { x: 2, y: y(db) + 4, class: "eq-axis" }).textContent = number.format(db); }
  const columns = [...document.querySelectorAll("#eq-bands .eq-band")].map(column => column.offsetLeft + column.offsetWidth / 2);
  const x = i => columns[i] ?? (width * (i + .5) / Math.max(1, bands.length));
  if (!parametric) for (let i = 0; i < bands.length; i++) node("line", { x1: x(i), x2: x(i), y1: y(12), y2: y(-24), class: "eq-track" });
  function freqX(f) {
    if (parametric || !bands.length) return AXIS + (width - AXIS - 8) * Math.log(f / 20) / Math.log(1000);
    if (f <= bands[0].frequency_hz) return x(0);
    for (let i = 1; i < bands.length; i++) if (f < bands[i].frequency_hz) return x(i - 1) + (x(i) - x(i - 1)) * Math.log(f / bands[i - 1].frequency_hz) / Math.log(bands[i].frequency_hz / bands[i - 1].frequency_hz);
    return x(bands.length - 1);
  }
  if ($("spectrum").checked && !view.cast && view.spectrum_db.length) {
    const rate = view.sample_rate || 48000, n = view.spectrum_db.length;
    const points = view.spectrum_db.map((db, i) => [i * rate / (2 * (n - 1)), db]).filter(([f]) => f >= 20 && f <= 20000).map(([f, db]) => `${freqX(f)},${PLOT_TOP + PLOT_HEIGHT - Math.max(0, Math.min(1, (db + 90) / 90)) * PLOT_HEIGHT}`).join(" ");
    node("polyline", { points, class: "eq-spectrum" });
  }
  if (showResponse) node("polyline", { points: response.frequencies.map((f, i) => `${freqX(f)},${y(response.gain_db[i])}`).join(" "), class: parametric ? "eq-curve" : "eq-response" });
  if (!parametric && bands.length) node("path", { d: smooth(bands.map((b, i) => [x(i), y(b.gain_db)])), class: "eq-curve" });
  if (parametric) for (const b of bands) node("circle", { cx: freqX(b.frequency_hz), cy: y(b.gain_db), r: 5, class: b.enabled ? "eq-point" : "eq-point off" });
  // Every band's frequency up to 10 bands, else as many as fit a label each 40 px, spread over the bands.
  if (!parametric && bands.length) {
    const labels = bands.length <= 10 ? bands.length : Math.min(bands.length, Math.max(2, Math.floor(width / 40)));
    for (let tick = 0; tick < labels; tick++) {
      const index = labels === 1 ? 0 : Math.floor(tick * (bands.length - 1) / (labels - 1));
      node("text", { x: x(index), y: height - 4, class: "eq-axis", "text-anchor": tick === 0 && labels > 1 ? "start" : tick === labels - 1 && labels > 1 ? "end" : "middle" }).textContent = frequency(bands[index].frequency_hz);
    }
  }
  if ($("spectrum").checked && !view.cast) for (const db of [0, -30, -60, -90]) node("text", { x: width - 2, y: PLOT_TOP + -db / 90 * PLOT_HEIGHT + 4, class: "eq-axis", "text-anchor": "end" }).textContent = db;
  if (parametric) for (const f of [20, 100, 1000, 10000, 20000]) node("text", { x: freqX(f), y: height - 4, class: "eq-axis", "text-anchor": "middle" }).textContent = frequency(f);
}
// A curve through every knob, as GTK's plot draws it.
function smooth(points) {
  let d = `M${points[0][0]},${points[0][1]}`;
  for (let i = 0; i < points.length - 1; i++) {
    const [p0, p1, p2, p3] = [points[i - 1] ?? points[i], points[i], points[i + 1], points[i + 2] ?? points[i + 1]];
    d += ` C${p1[0] + (p2[0] - p0[0]) / 6},${p1[1] + (p2[1] - p0[1]) / 6} ${p2[0] - (p3[0] - p1[0]) / 6},${p2[1] - (p3[1] - p1[1]) / 6} ${p2[0]},${p2[1]}`;
  }
  return d;
}
// Save names the output's edits; duplicate and rename name the copy or preset `preset`.
function askName(operation, preset = null) {
  const titles = { save: [tr("Save preset"), tr("Save")], duplicate: [tr("Duplicate preset"), tr("Duplicate")], rename: [tr("Rename preset"), tr("Rename")] };
  nameAction = operation === "duplicate" ? { operation, preset: preset.id } : operation === "rename" ? { operation, id: preset.id } : { operation };
  $("name-title").textContent = titles[operation][0];
  $("name-submit").textContent = titles[operation][1];
  $("name").value = preset ? preset.title : "";
  $("name-dialog").showModal(); $("name").focus(); $("name").select();
}
const format = (name) => document.querySelector(`input[name="eq-${name}-format"]:checked`).value;
// Each opening starts on Rufin JSON, as GTK builds its dialogs afresh.
function resetFormat(name) { document.querySelector(`input[name="eq-${name}-format"][value="Json"]`).checked = true; }
function showError(id, message) { $(id).textContent = message; $(id).hidden = !message; }
// AutoEQ's search, as GTK's dialog: the headphone picked becomes this output's equalizer.
let autoEqTimer, autoEqSearch = 0;
function openAutoEq(query) {
  $("autoeq-search").value = query; $("autoeq-dialog").showModal(); $("autoeq-search").focus(); void searchAutoEq();
}
async function searchAutoEq() {
  const query = $("autoeq-search").value, search = ++autoEqSearch;
  let found;
  try { found = await api(`/equalizer/autoeq?query=${encodeURIComponent(query)}`); }
  catch (error) { if (search === autoEqSearch) showError("autoeq-status", error.message); return; }
  if (search !== autoEqSearch) return;
  showError("autoeq-status", query.trim() && !found.length ? tr("No headphones found") : "");
  $("autoeq-results").replaceChildren(...found.map(headphone => {
    const row = element("button"); row.type = "button"; row.className = "pref-row";
    const label = element("span"); label.className = "pref-label"; label.append(element("span", headphone.name), element("small", headphone.source));
    row.append(label);
    row.addEventListener("click", async () => {
      row.disabled = true;
      try { await operation("auto_eq", { headphone }); $("autoeq-dialog").close(); }
      catch (error) { row.disabled = false; report(error); }
    });
    return row;
  }));
  $("autoeq-results").hidden = !found.length;
}
// A preset file's text as core's preset_file_text reads it: UTF-8, or Latin-1 when it is not.
async function fileText(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  try { return new TextDecoder("utf-8", { fatal: true }).decode(bytes); }
  catch { return Array.from(bytes, byte => String.fromCharCode(byte)).join(""); }
}
function setImportText(text) {
  $("import-text").value = text;
  document.querySelector(`input[name="eq-import-format"][value="${text.trimStart().startsWith("{") ? "Json" : "Apo"}"]`).checked = true;
  importChanged();
}
function importChanged() { $("import-accept").disabled = !$("import-text").value.trim(); showError("import-error", ""); }
// Every preset with what can be done to it, as GTK's Presets dialog.
function fillPresets() {
  if (!$("presets-dialog").open) return;
  // Your presets first, then the built-in ones.
  $("presets-list").replaceChildren(...[...presets.filter(p => !p.builtin), ...presets.filter(p => p.builtin)].map(preset => {
    const title = preset.builtin ? tr(preset.name) : preset.name;
    const row = element("div"); row.className = "pref-row";
    const label = element("span"); label.className = "pref-label"; label.append(element("span", title));
    if (preset.builtin) label.append(element("small", tr("Built in")));
    row.append(label);
    const actions = [["rufin-edit-copy-symbolic", tr("Duplicate preset"), () => askName("duplicate", { id: preset.id, title })]];
    if (!preset.builtin) actions.push(["rufin-document-edit-symbolic", tr("Rename preset"), () => askName("rename", { id: preset.id, title })]);
    actions.push(["rufin-document-send-symbolic", tr("Export preset"), async () => { exportPreset = preset.id; resetFormat("export"); await showExport(); $("export-dialog").showModal(); }]);
    if (!preset.builtin) actions.push(["rufin-user-trash-symbolic", tr("Delete preset"), async () => { if (confirm(`${tr("Delete preset")}\n${title}`)) await operation("delete", { id: preset.id }); }]);
    for (const [icon, name, act] of actions) {
      const button = element("button"); button.type = "button"; button.className = "icon-button"; button.title = button.ariaLabel = name;
      button.append(Object.assign(element("span"), { className: "icon" })); setIcon(button.firstElementChild, icon);
      button.addEventListener("click", action(async () => { await flush(); await act(); }));
      row.append(button);
    }
    return row;
  }));
}
let exportPreset = null;
async function showExport() {
  try { const { text } = await request("export", { preset: exportPreset, format: format("export") }); $("export-text").value = text; $("export-copy").disabled = $("export-save").disabled = false; }
  catch (error) { $("export-text").value = ""; report(error); $("export-copy").disabled = $("export-save").disabled = true; }
}
export function init() {
  const dialog = document.getElementById("equalizer-dialog");
  const popup = document.getElementById("playback-settings"), main = document.getElementById("playback-settings-main"), page = document.getElementById("playback-equalizer-page");
  const start = action(async () => { signature = ""; view = null; await refreshPresets(); render(await api("/equalizer")); watch(); await showOutputs(); });
  const stop = () => { clearTimeout(clipTimer); $("clip").hidden = true; stream?.close(); stream = null; void flush().then(() => view && request("commit")).catch(report); };
  // The popover keeps the page it was closed on, and shows the equalizer again when it opens there.
  enter = () => void start();
  exit = stop;
  const place = () => openPopup(popup, document.getElementById("playback-settings-button"), "center");
  const turn = (equalizer) => { main.hidden = equalizer; page.hidden = !equalizer; };
  const mount = () => { page.append($("body")); place(); void start().then(() => { if (popup.matches(":popover-open")) place(); }); };
  document.getElementById("open-equalizer").addEventListener("click", () => { dialog.append($("body")); dialog.showModal(); void start(); });
  document.getElementById("playback-equalizer").addEventListener("click", () => { turn(true); mount(); });
  $("back").addEventListener("click", () => { stop(); turn(false); place(); void showEqualizerState().catch(report); });
  popup.addEventListener("toggle", event => { if (page.hidden) return; if (event.newState === "closed") stop(); else mount(); });
  dialog.addEventListener("close", stop);
  // A modal dialog closes the popover; a preset dialog opened from its page comes back to it.
  for (const id of ["name-dialog", "import-dialog", "export-dialog", "autoeq-dialog", "presets-dialog"]) $(id).addEventListener("close", () => { if ($("body").parentElement === page && !shown()) place(); });
  $("preset").addEventListener("change", action(() => operation("select", { preset: $("preset").value || null })));
  $("mode").addEventListener("change", () => { signature = ""; render(view); void loadResponse().catch(report); });
  $("layout").addEventListener("change", action(async () => { await flush(); queue("Layout", { value: $("layout").value }); await commit(); }));
  $("band-picker").addEventListener("change", () => selectBand(Number($("band-picker").value)));
  bindNumber($("band-gain"), "BandGain", value => ({ index: selected, value }), value => { view.profile.bands[selected].gain_db = value; for (const input of document.querySelectorAll(`[data-eq-band="${selected}"][data-field="gain"]`)) input.value = value; });
  for (const [id, type] of [["enabled", "Enabled"], ["auto", "AutomaticPreamp"], ["crossfeed", "Crossfeed"], ["mono", "Mono"]]) $(id).addEventListener("change", action(async () => { queue(type, { value: $(id).checked }); await commit(); }));
  for (const [id, type] of tones) {
    const fields = id === "preamp" ? ["preamp", "parametric-preamp", "preamp-scale"] : [id, `${id}-scale`];
    const reflect = value => { for (const field of fields) $(field).value = value; if (id === "preamp") checked("auto", false); showResets(); };
    bindSlider($(`${id}-scale`), type, value => ({ value }), reflect);
    for (const field of fields.filter(field => !field.endsWith("scale"))) bindNumber($(field), type, value => ({ value }), reflect);
    if (id !== "preamp") $(`${id}-reset`).addEventListener("click", action(async () => { reflect(0); queue(type, { value: 0 }); await commit(); }));
  }
  $("reset").addEventListener("click", action(async () => {
    if (!confirm(`${tr("Reset to defaults?")}\n${tr("The settings in this section go back to their defaults.")}`)) return;
    queue("Flatten", null);
    await commit();
  }));
  document.getElementById("playback-settings-button").addEventListener("click", action(() => Promise.all([showOutputs(), showEqualizerState()])));
  for (const select of document.querySelectorAll("select.audio-output")) select.addEventListener("change", action(async () => {
    select.title = select.selectedOptions[0]?.textContent ?? "";
    await set("/playback/audio_output", JSON.parse(select.value));
    await showOutputs();
  }));
  $("assigned").addEventListener("change", action(() => operation("assign", { assigned: $("assigned").checked })));
  $("cast-format").addEventListener("change", action(async () => { queue("CastFormat", { value: $("cast-format").value }); await commit(); }));
  $("response").addEventListener("change", action(async () => { await loadResponse(); draw(); }));
  $("spectrum").addEventListener("change", () => { $("spectrum-unit").hidden = !$("spectrum").checked; watch(); });
  $("add").addEventListener("click", action(async () => { await flush(); queue("AddBand", null); await commit(); }));
  $("apply").addEventListener("click", action(() => operation("apply")));
  $("save").addEventListener("click", action(async () => { await flush(); if (view.save_target) await operation("save", { name: null }); else askName("save"); }));
  $("manage").addEventListener("click", action(async () => { await flush(); $("presets-dialog").showModal(); fillPresets(); }));
  $("name-form").addEventListener("submit", event => {
    event.preventDefault(); const { operation: command, ...target } = nameAction;
    void operation(command, { ...target, name: $("name").value.trim() }).then(() => $("name-dialog").close()).catch(report);
  });
  $("presets-autoeq").addEventListener("click", () => openAutoEq(""));
  $("autoeq-choose").addEventListener("click", () => openAutoEq(view.autoeq_offer || ""));
  $("autoeq-dismiss").addEventListener("click", action(() => operation("dismiss_auto_eq")));
  $("autoeq-search").addEventListener("input", () => { clearTimeout(autoEqTimer); autoEqTimer = setTimeout(() => void searchAutoEq(), 250); });
  $("presets-import").addEventListener("click", action(async () => { await flush(); resetFormat("import"); $("import-text").value = ""; importChanged(); $("import-dialog").showModal(); $("import-text").focus(); }));
  $("import-text").addEventListener("input", importChanged);
  $("import-open").addEventListener("click", () => $("file").click());
  $("file").addEventListener("change", action(async () => { const file = $("file").files[0]; if (file) setImportText(await fileText(file)); $("file").value = ""; }));
  $("import-paste").addEventListener("click", async () => { try { setImportText(await navigator.clipboard.readText()); } catch { $("import-text").focus(); } });
  $("import-accept").addEventListener("click", async () => {
    $("import-accept").disabled = true;
    try { await operation("import", { text: $("import-text").value, format: format("import") }); $("import-dialog").close(); }
    catch (error) { $("import-accept").disabled = false; showError("import-error", error.message); }
  });
  for (const input of document.querySelectorAll('input[name="eq-export-format"]')) input.addEventListener("change", () => void showExport());
  $("export-copy").addEventListener("click", async () => {
    const icon = $("export-copy").querySelector(".icon");
    try { await navigator.clipboard.writeText($("export-text").value); } catch { $("export-text").select(); return; }
    setIcon(icon, "rufin-object-select-symbolic"); setTimeout(() => setIcon(icon, "rufin-edit-copy-symbolic"), 1500);
  });
  $("export-save").addEventListener("click", () => {
    const url = URL.createObjectURL(new Blob([$("export-text").value], { type: "text/plain" }));
    const a = element("a"); a.href = url; a.download = format("export") === "Json" ? "equalizer.rufin-eq.json" : "equalizer.txt"; a.click();
    setTimeout(() => URL.revokeObjectURL(url), 0); $("export-dialog").close();
  });
  new ResizeObserver(draw).observe($("graph"));
}
