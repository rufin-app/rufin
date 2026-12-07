import { api } from "./connection.js";
import { $, notice } from "./ui.js";
import { openPreferences, setSensitive } from "./preferences.js";
import { showOutputs } from "./equalizer.js";

// Bit-perfect playback, as GTK's: the selected output's row beside the Audio output choice, and
// Preferences' group with a row per output Rufin can hold. Changes apply at once.
const report = (error) => notice(error.message);
// /playback/outputs as last fetched, what the playing stream gets (the playback view's
// `current.output_verdict`), and the check the playback view shows (`output_setup`).
let outputs = null, playing = null, check = null;
// The view each output's row shows; edits send its options back changed.
const views = new Map();
let refreshing = null, again = false;

// Shows /playback/outputs; equalizer.js fetches it.
export function showBitPerfect(next) {
  outputs = next;
  showRow();
  showGroup();
}

// Follows the playback view: what plays, and a check's progress while one shows.
export function followPlayback(value) {
  playing = value?.current?.output_verdict ?? null;
  const next = value?.output_setup ?? null;
  const changed = JSON.stringify(next) !== JSON.stringify(check);
  check = next;
  if (outputs) showRow();
  const shown = $("playback-settings").matches(":popover-open") || ($("preferences-dialog").open && !$("pref-playback").hidden);
  if ((changed || next) && shown) refresh();
}

// Fetches the outputs again, once more if something changed meanwhile.
function refresh() {
  if (refreshing) {
    again = true;
    return;
  }
  refreshing = showOutputs().catch(report).finally(() => {
    refreshing = null;
    if (again) {
      again = false;
      refresh();
    }
  });
}

// The selected output's switch; under the title the check of it while one runs or why it failed,
// what the playing stream gets while it is on, or that a device must be chosen first. The status
// follows core's presentation::bit_perfect_row_status.
function showRow() {
  const { bit_perfect: choice, selected, casting } = outputs;
  const row = $("playback-bit-perfect");
  row.hidden = choice === "hidden";
  setSensitive(row, !casting);
  const switchable = ["not_set_up", "off", "on"].includes(choice);
  $("playback-bit-perfect-switch").hidden = !switchable;
  $("playback-bit-perfect-tip-button").hidden = !switchable;
  $("playback-bit-perfect-switch").checked = choice === "on";
  const view = switchable ? outputs.bit_perfect_settings.find((view) => view.output === selected) : null;
  const status = $("playback-bit-perfect-status");
  const line = choice === "choose_device" ? { label: status.dataset.chooseDevice, tone: "plain" }
    : view && (view.checking || view.failed) ? { label: view.status, tone: "plain" }
    : view?.on ? playing
    : null;
  status.textContent = line ? (line.detail ? `${line.label} · ${line.detail}` : line.label) : "";
  // Green while every sample arrives unchanged, amber while they change, as GTK's.
  status.className = line ? `bit-perfect-status ${line.tone}` : "bit-perfect-status";
}

// A row per output, built again only when other outputs are listed; an open row stays open. With
// none, the note says what Rufin could hold.
function showGroup() {
  const listed = outputs.bit_perfect_settings;
  $("pref-bit-perfect-holding").hidden = listed.length === 0;
  $("pref-bit-perfect-none").hidden = listed.length > 0;
  const host = $("pref-bit-perfect-outputs");
  host.hidden = listed.length === 0;
  if ([...host.children].map((row) => row.dataset.output).join("\n") !== listed.map((view) => view.output).join("\n")) {
    const open = new Set([...host.children].filter((row) => row.open).map((row) => row.dataset.output));
    host.replaceChildren(...listed.map((view) => outputRow(view.output, open.has(view.output))));
  }
  views.clear();
  listed.forEach((view, index) => {
    views.set(view.output, view);
    showOutput(host.children[index], view);
  });
}

// Saves `output`'s options with `change` made to them.
async function edit(output, change) {
  const view = views.get(output);
  change(view.options);
  await api("/playback/bit-perfect-options", "POST", view.options);
  await showOutputs();
}

async function setBitPerfect(output, on) {
  await api("/playback/bit-perfect", "POST", { output, on });
  await showOutputs();
}

function outputRow(output, open) {
  const row = $("bit-perfect-output").content.firstElementChild.cloneNode(true);
  row.dataset.output = output;
  row.open = open;
  const field = (name) => row.querySelector(`[data-field="${name}"]`);
  field("on").addEventListener("change", (event) => {
    const on = event.target.checked;
    // An output never checked is checked first and turns on once that passes: the switch shows
    // the saved state until then.
    if (on && !views.get(output).options.checked) event.target.checked = false;
    void setBitPerfect(output, on).catch(report);
  });
  field("check").addEventListener("click", () =>
    void api("/playback/output-check", "POST", views.get(output).options).then(showOutputs).catch(report));
  field("full-mode").addEventListener("change", (event) =>
    void edit(output, (options) => { options.full_mode = event.target.checked; }).catch(report));
  field("delay").addEventListener("change", (event) => {
    const delay = Math.min(5000, Math.max(0, Math.round(Number(event.target.value) || 0)));
    void edit(output, (options) => { options.lock_delay_ms = delay; }).catch(report);
  });
  for (const receiver of row.querySelectorAll('[data-field="receiver"]'))
    receiver.querySelector("input").addEventListener("change", (event) => void edit(output, (options) => {
      options.receiver_codecs = options.receiver_codecs.filter((codec) => codec !== receiver.dataset.codec);
      if (event.target.checked) options.receiver_codecs.push(receiver.dataset.codec);
    }).catch(report));
  return row;
}

function showOutput(row, view) {
  const field = (name) => row.querySelector(`[data-field="${name}"]`);
  field("name").textContent = view.name;
  field("status").textContent = view.status;
  field("on").checked = view.on;
  field("on").setAttribute("aria-label", view.name);
  field("result").textContent = view.result ?? field("result").dataset.idle;
  field("checking").hidden = !view.checking;
  field("check").hidden = view.checking;
  field("check").textContent = view.options.checked || view.result ? field("check").dataset.again : field("check").dataset.check;
  field("full-mode-row").hidden = view.full_mode == null;
  // While the output is checked again in another mode, the switch keeps the mode asked for.
  if (view.full_mode != null && !view.checking) field("full-mode").checked = view.full_mode;
  field("rates-row").hidden = view.rates.length === 0;
  showRates(field("rates"), view);
  if (document.activeElement !== field("delay")) field("delay").value = view.options.lock_delay_ms;
  for (const receiver of row.querySelectorAll('[data-field="receiver"]')) {
    receiver.hidden = !view.asks_receiver;
    receiver.querySelector("input").checked = view.options.receiver_codecs.includes(receiver.dataset.codec);
  }
  field("decodes-row").hidden = view.receiver_decodes.length === 0;
  field("decodes").textContent = view.receiver_decodes.map((codec) => field("decodes").dataset[codec.toLowerCase()]).join(", ");
  field("volume-row").hidden = view.volume == null;
  field("volume").textContent = view.volume ?? "";
}

// A toggle per offered rate, pressed while the output plays it; the last one kept stays pressed.
function showRates(host, view) {
  if ([...host.children].map((toggle) => toggle.dataset.rate).join() !== view.rates.join())
    host.replaceChildren(...view.rates.map((rate) => {
      const toggle = Object.assign(document.createElement("button"), { type: "button", className: "rate-toggle", textContent: `${rate / 1000} kHz` });
      toggle.dataset.rate = rate;
      toggle.addEventListener("click", () => {
        const plays = toggle.getAttribute("aria-pressed") !== "true";
        void edit(view.output, (options) => {
          options.left_out_rates = options.left_out_rates.filter((left) => left !== rate);
          if (!plays) options.left_out_rates.push(rate);
        }).catch(report);
      });
      return toggle;
    }));
  const left = view.options.left_out_rates;
  const kept = view.rates.filter((rate) => !left.includes(rate)).length;
  for (const toggle of host.children) {
    const plays = !left.includes(Number(toggle.dataset.rate));
    toggle.setAttribute("aria-pressed", String(plays));
    toggle.disabled = plays && kept === 1;
  }
}

export function init() {
  // Holding an output silences everything else on it: the tip beside the switch says so, and
  // leads to the bit-perfect settings.
  $("playback-bit-perfect-settings").addEventListener("click", (event) => {
    event.preventDefault();
    $("playback-bit-perfect-tip").hidePopover();
    $("playback-settings").hidePopover();
    const audio = document.querySelector('input[name="playback-tab"][value="audio"]');
    audio.checked = true;
    audio.dispatchEvent(new Event("change", { bubbles: true }));
    openPreferences("playback");
    $("pref-bit-perfect").scrollIntoView({ block: "start" });
  });
  $("playback-bit-perfect-switch").addEventListener("change", (event) => {
    const on = event.target.checked;
    if (on && outputs.bit_perfect === "not_set_up") event.target.checked = false;
    void setBitPerfect(outputs.selected, on).catch(report);
  });
}
