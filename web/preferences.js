import { api, browserHeaders, state } from "./connection.js";
import { qualityControls } from "./audio-quality.js";
import { init as initController, refreshSessions } from "./controller.js";
import { closeIntegration, init as initIntegrations, integrationOpen, loadIntegrations, showIntegrations } from "./integrations.js";
import { openSource, ratings, sourceIcon, sources, updateSources } from "./sources.js";
import { hideLyricsStage, previewLyricsDisplay, showLyricsStage } from "./player.js";
import { showOutputs } from "./equalizer.js";
import { $, applyGrids, applyMotion, calm, clearSticky, el, icon, notice, openPopup, run, setSticky, tr, setLayoutSettings, wakeFullscreen } from "./ui.js";

let values = {};
// Each setting's default, by its path.
let defaults = {};
let shown = null;
// The setting whose change waits for the dialog that turns analysis on, if one does.
let awaitsAnalysis = null;
// The quality every source streams in, and the one the shown source streams in.
let streamQuality = null;

// The rows that change the sound, which a bit-perfect output leaves off.
const processing = [
  "/playback/loudness_normalization", "/playback/loudness_normalization_scope", "/playback/ebu_r128_target_lufs",
  "/playback/audio_fade_on_status_change", "/playback/playback_rate", "/playback/preserve_pitch",
];
// Rows that only apply while other settings are on, as GTK makes them insensitive.
const dependencies = {
  "/playback/stream_cache_gigabytes": "/playback/stream_cache_enabled",
  "/playback/stream_cache_skips_local": "/playback/stream_cache_enabled",
  "/layout/narrow_threshold": "/layout/narrow_enabled",
  "/layout/narrow_profile/left_sidebar": "/layout/narrow_enabled",
  "/layout/narrow_profile/right_sidebar": "/layout/narrow_enabled",
  "/fullscreen_background_image": "/fullscreen_dynamic_background",
  "/fullscreen_background_blur": ["/fullscreen_dynamic_background", "/fullscreen_background_image"],
  "/fullscreen_pane_box_opacity": "/fullscreen_pane_boxes",
  "/fullscreen_auto_hide_seconds": "/fullscreen_auto_hide",
  "/prefer_server_lyrics": "/external_lyrics_enabled",
  "/external_site_links/lastfm": "/external_site_links/enabled",
  "/external_site_links/musicbrainz": "/external_site_links/enabled",
  "/external_site_links/server": "/external_site_links/enabled",
};

// A range shows what it stores times its factor, with its unit, and its Reset while it is
// away from its default, as GTK's.
// A slider as GTK's scales: Reset before it while it is off its default, its value in a bubble over
// the knob while it moves, and the marks a setting has labelled under it.
function showRange(node) {
  node.nextElementSibling.textContent = node.value + (node.dataset.unit || "");
  node.parentElement.style.setProperty("--at", (node.value - node.min) / (node.max - node.min || 1));
  const fallback = defaults[node.dataset.setting] * (node.dataset.factor || 1);
  node.closest(".pref-range").querySelector(".pref-reset").style.visibility = Math.abs(node.value - fallback) > node.step / 2 ? "" : "hidden";
}

function rangeControls(node) {
  const range = node.parentElement;
  const slider = el("span", "pref-slider");
  slider.append(node, range.querySelector("output"));
  const reset = el("button", "icon-button pref-reset");
  reset.type = "button";
  reset.title = tr("Reset");
  reset.setAttribute("aria-label", tr("Reset"));
  reset.append(icon("rufin-view-refresh-symbolic"));
  reset.addEventListener("click", () => set(node.dataset.setting, defaults[node.dataset.setting]));
  range.append(reset, slider);
}

function showMarks(ranges) {
  for (const [path, range] of Object.entries(ranges))
    for (const node of document.querySelectorAll(`.pref-range input[data-setting="${path}"]`)) {
      node.min = range.min;
      node.max = range.max;
      if (node.parentElement.querySelector(".pref-marks")) continue;
      const marks = el("span", "pref-marks");
      marks.append(...range.marks.map((mark) => {
        const label = el("span", "", String(mark));
        label.style.setProperty("--at", (mark - range.min) / (range.max - range.min));
        return label;
      }));
      node.parentElement.append(marks);
    }
}

export function setSensitive(row, sensitive) {
  row.classList.toggle("insensitive", !sensitive);
  for (const input of row.querySelectorAll("input, select, button")) input.disabled = !sensitive;
}

// Every control naming a stored setting, in Preferences or the bar's settings popover, shows
// it and changes it. Choices hold their value as JSON.
function show(preferences) {
  shown = preferences;
  values = preferences.values;
  defaults = preferences.defaults;
  showMarks(preferences.ranges);
  for (const node of document.querySelectorAll("[data-setting]")) {
    const value = values[node.dataset.setting];
    if (value === undefined) continue;
    if (node.type === "checkbox") node.checked = !!value;
    else if (node.type === "radio") node.checked = node.value === JSON.stringify(value);
    else if (node.tagName === "SELECT") node.value = JSON.stringify(value);
    else node.value = node.dataset.factor ? value * node.dataset.factor : value;
    if (node.type === "range") showRange(node);
  }
  if (streamQuality) streamQuality.set(preferences.stream_quality);
  else streamQuality = qualityControls($("pref-stream-quality"), preferences.stream_quality,
    async (edit) => (await api("/stream/quality", "POST", { edit })).stream_quality);
  $("pref-server-recommendations").hidden = !preferences.server_recommendations_shown;
  for (const button of document.querySelectorAll("[data-reset-section]"))
    button.hidden = preferences.sections[button.dataset.resetSection] !== false;
  for (const node of document.querySelectorAll("[data-playback-row]"))
    node.hidden = !preferences.playback_rows[node.dataset.playbackRow];
  // The seconds row says what the seconds set under the chosen behavior.
  for (const node of document.querySelectorAll("[data-transition-seconds]")) node.textContent = preferences.transition.seconds_title;
  for (const node of document.querySelectorAll("[data-analysis-text]"))
    node.textContent = preferences.analysis[node.dataset.analysisText];
  $("analysis-form-heading").textContent = preferences.analysis.heading;
  $("analysis-form-body").textContent = preferences.analysis.body;
  // A bit-perfect output leaves Preferences' rows that change the sound off and says why, as GTK's.
  const off = preferences.playback_rows.processing_off;
  for (const path of processing)
    for (const node of $("pref-playback").querySelectorAll(`[data-setting="${path}"]`)) setSensitive(node.closest(".pref-row"), !off);
  for (const note of document.querySelectorAll("[data-processing-off]")) {
    note.hidden = !off;
    note.textContent = off ?? "";
  }
  for (const [path, owners] of Object.entries(dependencies))
    for (const node of document.querySelectorAll(`[data-setting="${path}"]`))
      setSensitive(node.closest(".pref-row"), [owners].flat().every((owner) => values[owner] !== false));
  applyGrids(values["/grid_favorite_badges"] !== false, values["/grid_star_ratings"] === true, values["/fit_covers"] === true);
  applyMotion(values["/reduce_motion"] === true);
  // Content size shows the size every page shares; with none, a page has its own.
  $("page-size").value = preferences.page_size ? JSON.stringify(preferences.page_size) : "";
  $("page-size-note").textContent = preferences.page_size ? tr("Covers, rows and text on every page") : tr("Custom");
  $("queue").style.setProperty("--display-scale", preferences.queue_size.scale);
  $("queue").style.setProperty("--display-text", preferences.queue_size.text);
  showCustomization(preferences);
  showIntegrations(preferences);
  showLyricsSettings(preferences.lyrics);
  // The sidebar follows its entries' order and visibility, as GTK's does.
  const nav = document.querySelector("#navigation nav");
  for (const entry of preferences.routes) {
    const link = nav.querySelector(`[data-route="${entry.item}"]`);
    if (!link) continue;
    link.hidden = !entry.visible;
    nav.append(link);
  }
  if (preferences.themes) renderThemes(preferences.themes, preferences.theme_preview, preferences.theme_errors, preferences.pane_styles);
  $("volume").dataset.step = values["/volume_step"];
  $("private-mode").lastElementChild.textContent = tr(values["/private_mode"] ? "Turn off private mode" : "Turn on private mode");
  setLayoutSettings({
    default_profile: { left_sidebar: values["/layout/default_profile/left_sidebar"], right_sidebar: values["/layout/default_profile/right_sidebar"] },
    narrow_enabled: values["/layout/narrow_enabled"],
    narrow_threshold: values["/layout/narrow_threshold"],
    narrow_profile: { left_sidebar: values["/layout/narrow_profile/left_sidebar"], right_sidebar: values["/layout/narrow_profile/right_sidebar"] },
    fullscreen_lyrics: values["/fullscreen_lyrics_visible"],
    fullscreen_lyrics_under: values["/fullscreen_lyrics_under_cover"],
    fullscreen_pane: values["/fullscreen_pane"],
    show_video: values["/playback/show_video"],
  });
  const player = $("fullscreen-player");
  player.dataset.background = values["/fullscreen_dynamic_background"] === false ? "" : values["/fullscreen_background_image"] === false ? "color" : "image";
  player.style.setProperty("--background-blur", values["/fullscreen_background_blur"]);
  player.toggleAttribute("data-pane-boxes", values["/fullscreen_pane_boxes"] === true);
  player.style.setProperty("--pane-box-opacity", values["/fullscreen_pane_box_opacity"]);
  player.dataset.autoHide = values["/fullscreen_auto_hide"] === false ? "" : values["/fullscreen_auto_hide_seconds"];
  wakeFullscreen();
  $("right-panel").classList.toggle("without-queue", values["/right_panel/queue_visible"] === false);
  $("right-panel").classList.toggle("without-lyrics", values["/lyrics_panel_visible"] === false);
}

// The lyrics settings set the font of the pane they were opened from, as GTK's.
let lyricsFullscreen = false;
const lyricsFont = () => lyricsFullscreen
  ? { family: "/fullscreen_lyrics_font_family", size: "/fullscreen_lyrics_font_size" }
  : { family: "/lyrics_font_family", size: "/lyrics_font_size" };

function showLyricsSettings(lyrics) {
  const language = $("lyrics-translation-language");
  if (language.options.length !== lyrics.translation_languages.length)
    language.replaceChildren(...lyrics.translation_languages.map((option) => new Option(option.title, JSON.stringify(option.id))));
  language.value = JSON.stringify(lyrics.translation_language);
  setSensitive(language.closest(".pref-row"), values["/translations"] !== "off");
  const font = lyricsFont();
  $("lyrics-font-family").value = values[font.family] || "";
  for (const [input, [min, max]] of [
    [$("lyrics-font-size"), lyrics.font_sizes],
    [document.querySelector('[data-setting="/inactive_lyrics_scale"]'), lyrics.inactive_scales],
    [document.querySelector('[data-setting="/lyrics_line_spacing"]'), lyrics.line_spacings],
  ]) {
    input.min = min;
    input.max = max;
  }
  $("lyrics-font-size").value = values[font.size] ?? lyrics.default_font_size;
  $("lyrics-font-size").dataset.default = lyrics.default_font_size;
  // The default color is the accent.
  const color = values["/lyrics_highlight_color"];
  $("lyrics-highlight-reset").style.visibility = color ? "" : "hidden";
  const probe = el("span");
  probe.style.color = "var(--accent)";
  document.body.append(probe);
  // A canvas writes the color as the hex the color field takes.
  const canvas = document.createElement("canvas").getContext("2d");
  canvas.fillStyle = getComputedStyle(probe).color;
  probe.remove();
  $("lyrics-highlight-color").value = color || canvas.fillStyle;
}

async function openLyricsSettings(fullscreen) {
  lyricsFullscreen = fullscreen;
  $("lyrics-stage").dataset.scope = fullscreen ? "fullscreen" : "sidebar";
  show(await api("/preferences"));
  const dialog = $("lyrics-settings-dialog");
  if (!dialog.open) dialog.showModal();
  showLyricsStage($("lyrics-stage"));
}

function initLyricsSettings() {
  $("lyrics-settings-dialog").addEventListener("close", () => hideLyricsStage($("lyrics-stage")));
  $("lyrics-highlight-color").addEventListener("change", (event) => set("/lyrics_highlight_color", event.target.value));
  $("lyrics-highlight-reset").addEventListener("click", () => set("/lyrics_highlight_color", null));
  $("lyrics-font-family").addEventListener("change", (event) => set(lyricsFont().family, event.target.value.trim() || null));
  // The default size is stored as none, so it follows the default.
  $("lyrics-font-size").addEventListener("change", (event) => {
    const size = Math.min(64, Math.max(12, Math.round(Number(event.target.value) || Number(event.target.dataset.default))));
    set(lyricsFont().size, size === Number(event.target.dataset.default) ? null : size);
  });
  // The browser lists the fonts it has once it is allowed to.
  $("lyrics-font-family").addEventListener("focus", () => {
    const list = $("lyrics-font-families");
    if (list.childElementCount || !window.queryLocalFonts) return;
    // Without the permission the family is typed.
    queryLocalFonts().then((fonts) => {
      const families = [...new Set(fonts.map((font) => font.family))].sort();
      list.replaceChildren(...families.map((family) => new Option(family)));
    }, () => {});
  }, { once: true });
  // A slider moves the lines while it is dragged, and stores where it is let go.
  for (const range of $("lyrics-settings-dialog").querySelectorAll("[data-preview]"))
    range.addEventListener("input", () => previewLyricsDisplay({ [range.dataset.preview]: controlValue(range) }));
}

// Theme: every theme as a preview tile, in the shapes GTK's Theme page draws; tiles with a
// choice of accents carry its swatch. System shows light above the diagonal and dark below it.
function themePreview(shapes, schemes) {
  const preview = el("span", "theme-preview");
  for (const colors of schemes) {
    const layer = el("span");
    for (const shape of shapes) {
      const node = shape.icon ? icon(shape.icon) : el("i");
      const fallback = shape.color === "accent" ? "var(--accent)" : "var(--accent-foreground)";
      Object.assign(node.style, {
        left: `${shape.x}px`, top: `${shape.y}px`, width: `${shape.width}px`, height: `${shape.height}px`,
        borderRadius: `${shape.radius}px`, background: colors[shape.color] || fallback, opacity: shape.alpha,
      });
      layer.append(node);
    }
    preview.append(layer);
  }
  return preview;
}

// Every theme picker shows them: the Theme page's and the first run's.
function renderThemes(themes, shapes, errors, paneStyles) {
  const current = JSON.stringify(values["/theme_preference"]);
  for (const grid of document.querySelectorAll(".theme-grid")) grid.replaceChildren(
    ...themes.map((theme) => {
      const tile = el("div", "theme-tile");
      const select = el("button", "theme-select");
      select.type = "button";
      select.role = "radio";
      select.title = theme.name;
      select.setAttribute("aria-label", theme.name);
      select.setAttribute("aria-checked", String(JSON.stringify(theme.preference) === current));
      select.append(themePreview(shapes, theme.preview ? [theme.preview] : [theme.light, theme.dark]));
      select.addEventListener("click", () => save({ operation: "theme", theme: theme.preference }));
      const footer = el("div", "theme-footer");
      footer.append(el("span", "theme-name", theme.name));
      const panes = el("button", "theme-panes icon-button");
      panes.type = "button";
      panes.title = tr("Raised panes");
      panes.setAttribute("aria-label", tr("Raised panes"));
      panes.setAttribute("aria-haspopup", "menu");
      panes.append(icon("rufin-sliders-2-symbolic"));
      panes.addEventListener("click", () => panesMenu(theme, paneStyles, panes));
      footer.append(panes);
      if (theme.accents.length) {
        const chosen = theme.accents.find((accent) => accent.name === theme.accent) || theme.accents[0];
        const button = el("button", "theme-accent");
        button.type = "button";
        button.title = chosen.title;
        button.setAttribute("aria-label", `${tr("Accent color")}: ${chosen.title}`);
        const swatch = el("span", "theme-swatch");
        swatch.style.background = chosen.color;
        button.append(swatch, icon("rufin-pan-down-symbolic"));
        button.addEventListener("click", () => accentMenu(theme, button));
        footer.append(button);
      }
      tile.append(select, footer);
      return tile;
    }),
  );
  for (const note of document.querySelectorAll(".theme-errors")) {
    note.textContent = errors.join("\n");
    note.hidden = !errors.length;
  }
}

// The standard themes share the app's accent; a theme with its own accents keeps its choice
// and becomes the theme, as GTK's tile dropdown does.
function accentMenu(theme, anchor) {
  const menu = $("theme-accent-menu");
  // A modal dialog takes input only inside itself, so the menu opens in the picker's.
  anchor.closest("dialog").append(menu);
  menu.replaceChildren(
    ...theme.accents.map((accent) => {
      const item = el("button", "menu-item");
      item.type = "button";
      item.role = "menuitemradio";
      item.setAttribute("aria-checked", String(accent.name === theme.accent));
      const swatch = el("span", "theme-swatch");
      swatch.style.background = accent.color;
      item.append(swatch, el("span", "", accent.title));
      item.addEventListener("click", () => {
        menu.hidePopover();
        save(theme.preference.Named
          ? { operation: "theme", theme: theme.preference, accent: accent.name }
          : { operation: "set", path: "/accent_preference", value: accent.name });
      });
      return item;
    }),
  );
  openPopup(menu, anchor, "end");
}

// A tile's pane styles, which leave the theme as chosen, as GTK's tile menu does; System's
// sets Light's and Dark's, which it follows.
function panesMenu(theme, styles, anchor) {
  const menu = $("theme-panes-menu");
  anchor.closest("dialog").append(menu);
  menu.replaceChildren(
    ...theme.panes.flatMap((target) => [
      el("div", "menu-heading", target.title || tr("Raised panes")),
      ...styles.map((choice) => {
        const item = el("button", "menu-item", choice.title);
        item.type = "button";
        item.role = "menuitemradio";
        item.setAttribute("aria-checked", String(choice.style === target.style));
        if (choice.style === target.style) item.append(icon("rufin-object-select-symbolic"));
        item.addEventListener("click", () => {
          menu.hidePopover();
          save({ operation: "theme_panes", theme: target.theme, style: choice.style });
        });
        return item;
      }),
    ]),
  );
  openPopup(menu, anchor, "end");
}

// Customization: the Layout tab's sidebar items, Home's blocks and the item menu preview.
function showCustomization(preferences) {
  const routes = preferences.routes;
  listRows($("pref-routes"), routes.map((entry, index) => ({
    key: entry.item, title: entry.title, subtitle: entry.subtitle, icon: entry.icon, visible: entry.visible,
    up: index > 0, down: index < routes.length - 1,
  })), (entry, change) => save(change.source
    ? { operation: "route", item: change.source, target: entry.key, after: change.after }
    : { operation: "route", item: entry.key, ...change }));
  // A hidden block keeps its place below the shown ones, as GTK's editor.
  const blocks = preferences.home_blocks;
  const shownBlocks = blocks.filter((entry) => entry.visible).length;
  listRows($("pref-home-blocks-list"), blocks.map((entry, index) => ({
    key: entry.block, title: entry.title, visible: entry.visible, can_toggle: entry.can_toggle, movable: entry.visible,
    options: entry.visible && entry.has_options ? blockOptions(entry) : null,
    up: entry.visible && index > 0, down: entry.visible && index + 1 < shownBlocks,
  })), (entry, change) => save(change.source
    ? { operation: "home_block", block: change.source, target: entry.key, after: change.after }
    : { operation: "home_block", block: entry.key, ...change }));
  showQuickMix(preferences.quick_mix);
  for (const node of document.querySelectorAll("[data-menu-item]"))
    node.setAttribute("aria-pressed", String(values["/context_menu/items"]?.find((entry) => entry.item === node.dataset.menuItem)?.visible ?? true));
  document.querySelector("[data-menu-rating]").setAttribute("aria-pressed", String(values["/context_menu/rating_visible"] !== false));
}

// Quick mix in one container, as GTK's: its entries as chips in their Home order, each with a
// filled check that drops it, dragged to reorder; the templates not in it after them, faded,
// each with + that appends it; and the smart playlists, + copying one's rules.
function showQuickMix(editor) {
  const chip = (choice) => {
    const node = el("span", "quick-mix-chip");
    node.classList.toggle("added", choice.added);
    node.append(icon(choice.icon));
    if (choice.added && choice.entry !== undefined) {
      const handle = icon("rufin-list-drag-handle-symbolic");
      handle.classList.add("quick-mix-handle");
      node.append(handle);
    }
    node.append(el("span", "quick-mix-chip-title", choice.title));
    const toggle = el("button", "icon-button");
    toggle.type = "button";
    const title = tr(choice.added ? "Remove" : "Add");
    toggle.title = title;
    toggle.setAttribute("aria-label", `${title}: ${choice.title}`);
    toggle.append(icon(choice.added ? "rufin-object-select-symbolic" : "rufin-list-add-symbolic"));
    const { entry, template, playlist } = choice;
    toggle.onclick = () => save({ operation: "quick_mix", entry, template, playlist });
    node.append(toggle);
    return node;
  };
  const choices = el("div", "quick-mix-chips");
  const entries = new Map();
  const movable = (node) => entries.has(node);
  for (const choice of editor.choices) {
    const node = chip(choice);
    choices.append(node);
    if (choice.entry === undefined) continue;
    entries.set(node, choice.entry);
    node.title = tr("Drag to reorder");
    // The dragged entry lands before the entry that follows it, or after the one it follows.
    node.addEventListener("pointerdown", (event) => {
      if (event.button || event.target.closest("button")) return;
      event.preventDefault();
      dragToReorder(choices, node, movable, (next, previous) =>
        save({ operation: "quick_mix", entry: choice.entry, target: entries.get(next ?? previous), after: !next }));
    });
  }
  const playlists = el("div", "quick-mix-chips");
  playlists.append(...editor.playlists.map(chip));
  const parts = [choices];
  if (editor.playlists.length)
    parts.push(el("h5", "quick-mix-heading", tr("Smart playlists")), playlists);
  $("pref-quick-mix").replaceChildren(...parts);
}

// A shown Home block's own choices, under its row: how many items it lists and the rows its
// columns stack.
function blockOptions(entry) {
  const options = el("div", "pref-block-options");
  const items = el("label");
  const count = el("input");
  count.type = "number";
  count.min = 1;
  count.max = 24;
  count.step = 1;
  count.value = entry.items;
  count.onchange = () => save({ operation: "home_block", block: entry.block, items: Number(count.value) });
  items.append(el("span", "", tr("Items")), count);
  const rows = el("div", "pref-block-rows");
  const group = el("div", "segmented");
  group.role = "radiogroup";
  group.title = tr("One row shows albums and artists as cards");
  group.setAttribute("aria-label", tr("Rows"));
  for (const value of [0, 1, 2, 3]) {
    const choice = el("label");
    const radio = el("input");
    radio.type = "radio";
    radio.name = `home-block-rows-${entry.block}`;
    radio.checked = value === (entry.rows ?? 0);
    radio.onchange = () => save({ operation: "home_block", block: entry.block, rows: value });
    choice.append(radio, value ? String(value) : tr("Automatic"));
    group.append(choice);
  }
  rows.append(el("span", "", tr("Rows")), group);
  options.append(items, rows);
  return options;
}

// The rows of an ordered list, as GTK's reorder rows: a drag handle, the entry, buttons that
// move it and the switch that shows it, with the entry's `options` under them. `edit` takes
// {visible}, {delta}, or {source, after} when another entry of the list is let go before or
// after this one. A row dragged by its handle moves among the others as it goes, as GTK's
// does; an entry that is not `movable` stays where it is.
function listRows(host, entries, edit) {
  const byRow = new Map();
  const movable = (row) => byRow.get(row)?.movable !== false;
  host.replaceChildren(
    ...entries.map((entry) => {
      const row = el("div", "pref-row pref-list-row");
      row.dataset.key = entry.key;
      byRow.set(row, entry);
      const handle = icon("rufin-list-drag-handle-symbolic");
      handle.classList.add("pref-drag");
      handle.classList.toggle("insensitive", entry.movable === false);
      handle.title = tr("Drag to reorder");
      row.append(handle);
      if (entry.icon) row.append(icon(entry.icon));
      const label = el("span", "pref-label");
      label.append(el("span", "", entry.title));
      if (entry.subtitle) label.append(el("small", "", entry.subtitle));
      row.append(label);
      for (const [delta, name, title, enabled] of [
        [-1, "rufin-go-up-symbolic", tr("Move up"), entry.up],
        [1, "rufin-go-down-symbolic", tr("Move down"), entry.down],
      ]) {
        const move = el("button", "icon-button");
        move.type = "button";
        move.title = title;
        move.setAttribute("aria-label", `${title}: ${entry.title}`);
        move.disabled = !enabled;
        move.append(icon(name));
        move.onclick = () => edit(entry, { delta });
        row.append(move);
      }
      const visible = el("input");
      visible.type = "checkbox";
      visible.role = "switch";
      visible.checked = entry.visible;
      visible.disabled = entry.can_toggle === false;
      visible.setAttribute("aria-label", entry.title);
      visible.onchange = () => edit(entry, { visible: visible.checked });
      row.append(visible);
      if (entry.options) row.append(entry.options);
      handle.addEventListener("pointerdown", (event) => {
        if (!movable(row) || event.button) return;
        event.preventDefault();
        // The dragged row lands before the row that follows it, or after the one it follows.
        dragToReorder(host, row, movable, (next, previous) =>
          next ? edit(byRow.get(next), { source: entry.key, after: false })
            : edit(byRow.get(previous), { source: entry.key, after: true }));
      });
      return row;
    }),
  );
}

// Drags `item` among the children of `host` that are `movable`; the ones it passes make way,
// as GTK's reorder rows do, across a line it shares with them or along the list. Let go in a
// new place, `drop` takes the movable items now after and before it; elsewhere, or cancelled,
// everything goes back.
function dragToReorder(host, item, movable, drop) {
  item.classList.add("reorder-dragging");
  const start = [...host.children];
  const drag = (event) => {
    // The movable item nearest the pointer, so the gaps between them and the space past the
    // ends keep it moving.
    const distance = (other) => {
      const rect = other.getBoundingClientRect();
      const x = Math.max(rect.left - event.clientX, 0, event.clientX - rect.right);
      const y = Math.max(rect.top - event.clientY, 0, event.clientY - rect.bottom);
      return x * x + y * y;
    };
    const over = [...host.children].filter((other) => other !== item && movable(other))
      .reduce((nearest, other) => (!nearest || distance(other) < distance(nearest) ? other : nearest), null);
    if (!over) return;
    // It takes the other's place once the pointer is past its middle, so items of different
    // sizes do not trade places back and forth.
    const rect = over.getBoundingClientRect();
    const own = item.getBoundingClientRect();
    const after = Boolean(item.compareDocumentPosition(over) & Node.DOCUMENT_POSITION_FOLLOWING);
    const past = Math.abs(own.top - rect.top) < 1
      ? event.clientX > rect.left + rect.width / 2
      : event.clientY > rect.top + rect.height / 2;
    if (after !== past) return;
    const boxes = new Map([...host.children].map((other) => [other, other.getBoundingClientRect()]));
    host.insertBefore(item, after ? over.nextSibling : over);
    if (calm()) return;
    for (const [other, box] of boxes) {
      const now = other.getBoundingClientRect();
      const [x, y] = [box.left - now.left, box.top - now.top];
      if (other !== item && (x || y))
        other.animate([{ transform: `translate(${x}px, ${y}px)` }, { transform: "none" }], { duration: 160, easing: "ease-out" });
    }
  };
  const end = (event) => {
    removeEventListener("pointermove", drag);
    removeEventListener("pointerup", end);
    removeEventListener("pointercancel", end);
    item.classList.remove("reorder-dragging");
    const order = [...host.children];
    if (order.every((other, index) => other === start[index])) return;
    const place = order.indexOf(item);
    const next = order[place + 1];
    const previous = order[place - 1];
    if (event.type === "pointerup" && ((next && movable(next)) || (previous && movable(previous))))
      drop(next && movable(next) ? next : null, previous);
    else host.replaceChildren(...start);
  };
  // The window hears the drag: an item that changes place would let go of a captured pointer.
  addEventListener("pointermove", drag);
  addEventListener("pointerup", end);
  addEventListener("pointercancel", end);
}

function save(edit) {
  return run(async () => {
    try {
      show(await api("/preferences", "POST", edit));
    } catch (error) {
      show(await api("/preferences"));
      throw error;
    }
  });
}

function set(path, value) {
  return save({ operation: "set", path, value });
}

// Opens the dialog that turns analysis on, As you play picked; confirming saves `waits`, a
// setting change, after the form.
function askAnalysis(waits) {
  const asks = $("analysis-form-dialog");
  awaitsAnalysis = waits;
  asks.querySelector("input").checked = true;
  asks.returnValue = "cancel";
  asks.showModal();
}

function controlValue(node) {
  if (node.type === "checkbox") return node.checked;
  if (node.type === "range") return Number(node.value) / (node.dataset.factor || 1);
  if (node.type === "number") return Number(node.value);
  if (node.type === "password") return node.value.trim();
  return JSON.parse(node.value);
}

const sizeText = (bytes) => {
  if (bytes == null) return tr("Unavailable");
  const units = ["B", "KB", "MB", "GB", "TB"];
  let index = 0;
  while (bytes >= 1000 && index < units.length - 1) [bytes, index] = [bytes / 1000, index + 1];
  return `${index ? bytes.toFixed(1) : bytes} ${units[index]}`;
};

function showStorage(summary) {
  $("pref-storage-total").textContent = sizeText(summary.total_bytes);
  for (const cache of summary.caches) {
    const row = document.querySelector(`[data-cache="${cache.kind}"]`);
    if (row) row.querySelector("small").textContent = sizeText(cache.bytes);
  }
}

// A row that opens something, as GTK's activatable rows with their chevron.
function linkRow(title, subtitle, action, leading = null) {
  const row = el("button", "pref-row pref-link");
  row.type = "button";
  const label = el("span", "pref-label");
  label.append(el("span", "", title));
  if (subtitle) label.append(el("small", "", subtitle));
  if (leading) row.append(leading);
  row.append(label, icon("rufin-go-next-symbolic"));
  row.addEventListener("click", () => run(action));
  return row;
}

// Library: the sources, each opening its actions, as GTK's Library page.
async function renderLibrary() {
  const configured = await api("/sources");
  updateSources(configured);
  $("pref-sources").replaceChildren(
    ...configured.sources.map((item) =>
      linkRow(item.name, item.id === state.source ? tr("Selected") : "", () => showSource(item), sourceIcon(item.kind))),
  );
  if (!configured.sources.length) $("pref-sources").append(el("div", "pref-row", tr("No sources configured")));
  const scope = $("pref-activity-source");
  const chosen = scope.value;
  scope.replaceChildren(new Option(tr("All"), ""), ...configured.sources.map((item) => new Option(item.name, item.id)));
  scope.value = configured.sources.some((item) => item.id === chosen) ? chosen : "";
}

// Activity: the history downloads as the chosen file, and a picked file imports, as in GTK.
async function exportActivity() {
  const format = $("pref-activity-format").value;
  const response = await fetch(`/api/activity/export?${new URLSearchParams({ format, source: $("pref-activity-source").value })}`,
    { headers: browserHeaders() });
  if (!response.ok) throw new Error((await response.json()).error || tr("Request failed ({status})", { status: response.status }));
  const url = URL.createObjectURL(await response.blob());
  const link = el("a");
  link.href = url;
  link.download = format === "jsonl" ? "activity.jsonl" : "activity.csv";
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

async function importActivity(file) {
  setSticky("activity-import", { title: tr("Matching tracks..."), progress: null });
  try {
    const response = await fetch("/api/activity/import",
      { method: "POST", headers: { ...browserHeaders(), "Content-Type": "application/octet-stream" }, body: file });
    const result = await response.json();
    if (!response.ok) throw new Error(result.error || tr("Request failed ({status})", { status: response.status }));
    notice(result.message);
  } finally {
    clearSticky("activity-import");
  }
}

// The switches the sources' owner sets. Core words the tag write switch, with the ratings
// still to write, and the question asked before the stored values are written.
function showRatingWrites() {
  if (!ratings) return;
  $("pref-half-stars").checked = ratings.half_stars;
  const setting = ratings.tag_writes;
  $("pref-tag-writes").checked = setting.enabled;
  $("pref-tag-writes-title").textContent = setting.texts.title;
  $("pref-tag-writes-subtitle").textContent = setting.texts.subtitle;
  $("pref-tag-writes-tip-button").title = setting.texts.tip_label;
  $("pref-tag-writes-tip-button").ariaLabel = setting.texts.tip_label;
  $("pref-tag-writes-tip").replaceChildren(...setting.texts.tip.split("\n\n").map((text) => {
    const paragraph = document.createElement("p");
    paragraph.textContent = text;
    return paragraph;
  }));
  $("pref-stored-tags-title").textContent = setting.texts.stored_title;
  $("pref-stored-tags-subtitle").textContent = setting.stored_subtitle;
  $("stored-tags-heading").textContent = setting.texts.heading;
  $("stored-tags-body").textContent = setting.texts.body;
  $("stored-tags-confirm").textContent = setting.texts.confirm;
}

function setRatingSwitch(path, enabled) {
  return run(async () => {
    try {
      await api(path, "POST", { enabled });
    } catch (error) {
      showRatingWrites();
      throw error;
    }
  });
}

function showSource(item) {
  showPage("source", item.name);
  const action = (title, run, className = "") => {
    const row = el("button", `pref-row pref-action ${className}`, title);
    row.type = "button";
    row.addEventListener("click", () => runAction(run));
    return row;
  };
  const runAction = (task) => run(async () => {
    await task();
    await renderLibrary();
  });
  $("pref-source-actions").replaceChildren(
    action(tr("Use This Source"), async () => {
      await api("/sources/select", "POST", { id: item.id });
      state.source = item.id;
    }),
    action(tr("Resync Library"), () => api("/sources/refresh", "POST", { id: item.id })),
    action(tr("Server Settings"), () => openSource(item)),
    action(tr("Forget Source"), async () => {
      if (!confirm(tr("Remove everything Rufin keeps about {name}, including its favorites, ratings and lyrics?", { name: item.name }))) return;
      await api("/sources", "DELETE", { id: item.id });
      showPage("library");
    }, "destructive"),
  );
}

// Downloads: one source's download quality, as GTK's Downloads page picks a source.
let downloadSources = [];
let downloadQuality = null;
async function renderDownloads() {
  downloadSources = (await api("/sources")).sources.filter((item) => item.download_quality);
  const select = $("pref-download-source");
  const chosen = select.value;
  select.replaceChildren(...downloadSources.map((item) => new Option(item.name, item.id)));
  select.value = downloadSources.some((item) => item.id === chosen) ? chosen : downloadSources[0]?.id || "";
  const item = downloadSources.find((source) => source.id === select.value);
  $("pref-download-quality").hidden = !item;
  if (!item) return;
  if (!downloadQuality)
    downloadQuality = qualityControls($("pref-download-quality"), item.download_quality, async (edit) => {
      const source = downloadSources.find((entry) => entry.id === select.value);
      const result = await api("/downloads/quality", "POST", { source: source.id, edit });
      source.download_quality = result.download_quality;
      return result.download_quality;
    });
  else downloadQuality.set(item.download_quality);
}

function showPage(page, title = null) {
  for (const tab of document.querySelectorAll(".pref-tab[data-page]"))
    tab.setAttribute("aria-selected", String(tab.dataset.page === page));
  for (const panel of document.querySelectorAll(".pref-content > section"))
    panel.hidden = panel.id !== `pref-${page}`;
  const tab = document.querySelector(`.pref-tab[data-page="${page}"]`);
  $("preferences-page-title").textContent = title || tab?.textContent.trim() || "";
  $("preferences-dialog").classList.add("showing-page");
  $("preferences-dialog").classList.toggle("in-subpage", page === "source");
  closeIntegration();
  if (page === "storage") run(async () => showStorage(await api("/preferences/storage")));
  if (page === "library") run(renderLibrary);
  if (page === "integrations") loadIntegrations();
  if (page === "playback") run(showOutputs);
  if (page === "controller") run(refreshSessions);
  if (page === "downloads") run(renderDownloads);
}

// Opens Preferences at `page`, as the source menu's Manage opens GTK's Library page.
function openPreferences(page = "general") {
  const dialog = $("preferences-dialog");
  showPage(page);
  if (page === "general" && matchMedia("(max-width: 640px)").matches) dialog.classList.remove("showing-page");
  if (!dialog.open) dialog.showModal();
  run(async () => show(await api("/preferences")));
}

function init() {
  const dialog = $("preferences-dialog");
  document.addEventListener("change", (event) => {
    const node = event.target.closest("[data-setting]");
    if (node) {
      const path = node.dataset.setting;
      const value = controlValue(node);
      // EBU R128 and the waveform seekbar need analysis: while it is off, the dialog that turns
      // it on comes first, and the control shows the old value until then.
      const measured = (path === "/playback/loudness_normalization" && value === "EbuR128") ||
        (path === "/seekbar_waveform_enabled" && value);
      const analysisOff = values["/analysis_form"] === "Off";
      if (measured && analysisOff) {
        show(shown);
        askAnalysis({ path, value });
        return;
      }
      set(path, value);
      // Adaptive fits each overlap to what analysis measured and stays chosen without it: the
      // dialog follows it.
      if (path === "/playback/transition_mode" && value === "Adaptive" && analysisOff) askAnalysis(null);
    }
    if (event.target.name === "page-size" && event.target.value) save({ operation: "page_size", size: JSON.parse(event.target.value) });
    // A page's tabs: the radios named for them show the part each names.
    for (const tab of document.querySelectorAll(`[data-tabs="${event.target.name}"]`)) tab.hidden = tab.dataset.tab !== event.target.value;
  });
  // Each item menu entry shows or hides itself, as GTK's preview.
  for (const entry of document.querySelectorAll("[data-menu-item]"))
    entry.addEventListener("click", () => {
      const visible = entry.getAttribute("aria-pressed") !== "true";
      set("/context_menu/items", (values["/context_menu/items"] || []).map((item) =>
        item.item === entry.dataset.menuItem ? { ...item, visible } : item));
    });
  document.querySelector("[data-menu-rating]").addEventListener("click", (event) =>
    set("/context_menu/rating_visible", event.currentTarget.getAttribute("aria-pressed") !== "true"));
  initIntegrations();
  initController();
  initLyricsSettings();
  for (const node of document.querySelectorAll(".pref-range input")) rangeControls(node);
  for (const button of document.querySelectorAll("[data-reset-section]"))
    button.addEventListener("click", () => {
      const body = button.dataset.resetSection === "library_reading"
        ? tr("Albums and artists are grouped again from your files' tags, which can take a while in a large library.")
        : tr("The settings in this section go back to their defaults.");
      if (confirm(`${tr("Reset to defaults?")}\n${body}`))
        save({ operation: "reset", section: button.dataset.resetSection });
    });
  document.addEventListener("input", (event) => {
    if (event.target.matches(".pref-range input")) showRange(event.target);
  });
  $("open-preferences").addEventListener("click", () => {
    $("main-menu").hidePopover();
    openPreferences();
  });
  $("pref-add-source").addEventListener("click", () => openSource());
  $("pref-download-source").addEventListener("change", () => run(renderDownloads));
  $("pref-activity-export").addEventListener("click", () => run(exportActivity));
  $("pref-activity-import").addEventListener("click", () => $("pref-activity-file").click());
  $("pref-activity-file").addEventListener("change", (event) => {
    const [file] = event.target.files;
    event.target.value = "";
    if (file) run(() => importActivity(file));
  });
  $("pref-half-stars").addEventListener("change", (event) =>
    setRatingSwitch("/sources/half-stars", event.target.checked));
  $("pref-tag-writes").addEventListener("change", (event) =>
    setRatingSwitch("/sources/tag-writes", event.target.checked));
  // Writing what is already stored asks first.
  $("pref-stored-tags").addEventListener("click", () => {
    $("stored-tags-dialog").returnValue = "cancel";
    $("stored-tags-dialog").showModal();
  });
  $("stored-tags-dialog").addEventListener("close", (event) => {
    if (event.target.returnValue === "confirm") run(() => api("/sources/write-stored-tags", "POST"));
  });
  $("analysis-form-dialog").addEventListener("close", (event) => {
    if (event.target.returnValue !== "confirm") return;
    const form = event.target.querySelector("input:checked").value;
    const waits = awaitsAnalysis;
    // The form first, then the setting that waits for it.
    run(async () => {
      show(await api("/preferences", "POST", { operation: "set", path: "/analysis_form", value: form }));
      if (waits) set(waits.path, waits.value);
    });
  });
  // The source dialog saved a source: Library shows it.
  document.addEventListener("rufin-sources", () => {
    if (dialog.open && !$("pref-library").hidden) run(renderLibrary);
  });
  $("playback-settings-button").addEventListener("click", () => run(async () => show(await api("/preferences"))));
  $("main-menu-button").addEventListener("click", () => run(async () => show(await api("/preferences"))));
  $("private-mode").addEventListener("click", () => {
    $("main-menu").hidePopover();
    set("/private_mode", !values["/private_mode"]);
  });
  $("preferences-back").addEventListener("click", () => {
    if (integrationOpen()) closeIntegration();
    else if (dialog.classList.contains("in-subpage")) showPage("library");
    else dialog.classList.remove("showing-page");
  });
  for (const tab of document.querySelectorAll(".pref-tab[data-page]"))
    tab.addEventListener("click", () => showPage(tab.dataset.page));
  for (const link of dialog.querySelectorAll("[data-open]"))
    link.addEventListener("click", () => {
      dialog.close();
      $(link.dataset.open).click();
    });
  for (const row of document.querySelectorAll("[data-cache]"))
    row.querySelector("button").addEventListener("click", () => {
      if (confirm(tr("Clear this cache?")))
        run(async () => showStorage(await api("/preferences/storage", "POST", { kind: row.dataset.cache })));
    });
}

// Shows the stored settings on every control that names one, outside Preferences too.
const showSettings = async () => show(await api("/preferences"));

export { init, listRows, openLyricsSettings, openPreferences, save, set, showRatingWrites, showSettings };
