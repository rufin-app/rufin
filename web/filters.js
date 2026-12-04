// A list's filters: the toolbar's Filter button and its popover turn them on, beside the
// order the list is in, and a chip under the toolbar shows each filter that is on, opens
// it and removes it.
import { $, button, el, icon, openPopup, run, tr } from "./ui.js";
import { api, state } from "./connection.js";
import { ratingRow } from "./menus.js";

// What the page says of its filters: the ones it offers, the ones it has on, their chips.
let shown = { support: {}, set: {}, chips: [] };
let apply = () => {};
let save = () => {};
let genreTimer = null;
let genreRequest = 0;
// Whether the read being shown is one a filter asked for.
let changing = false;

// Each filter's row in the popover, by the name core gives the filter, with the page's
// word for offering it.
const offers = {
  Favorites: "favorites",
  Downloaded: "downloaded",
  Videos: "videos",
  Genre: "genres",
  Year: "years",
  Rating: "rating",
  Added: "added",
  Fidelity: "fidelity",
};

const none = {
  favorites: false,
  downloaded: false,
  videos: false,
  genres: [],
  year_from: null,
  year_to: null,
  rating: null,
  added_days: null,
  fidelity: null,
};

// The filters with one turned off.
function without(set, kind) {
  return {
    ...set,
    ...{
      Favorites: { favorites: false },
      Downloaded: { downloaded: false },
      Videos: { videos: false },
      Genre: { genres: [] },
      Year: { year_from: null, year_to: null },
      Rating: { rating: null },
      Added: { added_days: null },
      Fidelity: { fidelity: null },
    }[kind],
  };
}

function year(id) {
  const text = $(id).value.trim(),
    value = Number(text);
  return /^\d+$/.test(text) && value >= 1 && value <= 9999 ? value : null;
}

const chosen = (name) => shown.set.genres.some((genre) => genre.toLowerCase() === name.toLowerCase());

async function loadGenres() {
  if (!state.source) return;
  const request = ++genreRequest;
  const result = await api(
    `/genre-names?${new URLSearchParams({ source: state.source, ...(state.selectedLibrary ? { folder: state.selectedLibrary } : {}), q: $("filter-genre-search").value })}`,
  );
  if (request !== genreRequest) return;
  // The chosen genres lead, so what is on shows without a search.
  const names = [...shown.set.genres.filter((genre) => !result.genres.some((name) => name.toLowerCase() === genre.toLowerCase())), ...result.genres];
  names.sort((a, b) => Number(chosen(b)) - Number(chosen(a)));
  $("filter-genre-options").replaceChildren(
    ...names.map((name) => {
      const option = el("label", "filter-genre-option");
      const check = el("input");
      check.type = "checkbox";
      check.checked = chosen(name);
      check.addEventListener("change", () =>
        run(() =>
          apply({
            ...shown.set,
            genres: check.checked ? [...shown.set.genres, name] : shown.set.genres.filter((genre) => genre.toLowerCase() !== name.toLowerCase()),
          }),
        ),
      );
      option.append(check, el("span", "", name));
      return option;
    }),
  );
}

// Opens `popup` at `anchor`, as a popover of the one `anchor` is in where it is in one.
function openAt(popup, anchor, align) {
  if (!popup.matches(":popover-open")) popup.showPopover({ source: anchor });
  const rect = anchor.getBoundingClientRect();
  const left = align === "end" ? rect.right - popup.offsetWidth : rect.left;
  popup.style.left = `${Math.max(8, Math.min(left, innerWidth - popup.offsetWidth - 8))}px`;
  popup.style.top = `${Math.max(8, Math.min(rect.bottom + 8, innerHeight - popup.offsetHeight - 8))}px`;
}

async function openGenres(anchor = $("filter-genre"), align = "end") {
  $("filter-genre-search").value = "";
  await loadGenres();
  openAt($("filter-genre-menu"), anchor, align);
  $("filter-genre-search").focus();
}

// The years a list keeps, with a button for each decade.
function years() {
  const box = el("div", "filter-years");
  const field = (value, label) => {
    const input = el("input");
    input.type = "text";
    input.inputMode = "numeric";
    input.maxLength = 4;
    input.placeholder = tr("Any");
    input.setAttribute("aria-label", label);
    input.value = value ?? "";
    return input;
  };
  const from = field(shown.set.year_from, tr("Minimum year")),
    to = field(shown.set.year_to, tr("Maximum year"));
  const read = (input) => (/^\d{4}$/.test(input.value.trim()) ? Number(input.value) : null);
  const keep = () => run(() => apply({ ...shown.set, year_from: read(from), year_to: read(to) }));
  from.addEventListener("change", keep);
  to.addEventListener("change", keep);
  const range = el("div", "filter-year-range");
  range.append(from, el("span", "", "–"), to);
  const decades = el("div", "filter-decades");
  for (let decade = 1950; decade <= 2020; decade += 10)
    decades.append(
      button(
        tr("{year}s", { year: decade }),
        () => {
          from.value = decade;
          to.value = decade + 9;
          keep();
        },
        null,
        "filter-decade",
      ),
    );
  box.append(range, decades);
  return box;
}

// The values a filter offers, as its row's choices list them.
function choices(select) {
  const list = el("div", "filter-choices");
  list.setAttribute("role", "listbox");
  for (const option of select.options) {
    const choice = button(
      option.textContent,
      () => {
        select.value = option.value;
        select.dispatchEvent(new Event("change"));
        $("filter-chip-menu").hidePopover();
      },
      null,
      "filter-choice",
    );
    choice.setAttribute("role", "option");
    choice.setAttribute("aria-selected", String(option.selected));
    if (option.selected) choice.append(icon("rufin-object-select-symbolic"));
    list.append(choice);
  }
  return list;
}

// The Rating filter as core keeps it: Above or Below a rating, or Between two, in half stars.
// Its row's choices are the ways it compares, in core's order.
const operator = (rating) => (rating ? ["", "Above", "Below", "Between"].indexOf(Object.keys(rating)[0]) : 0);
const halves = (rating) => (rating.Between ? [rating.Between.low, rating.Between.high] : [(rating.Above ?? rating.Below).halves]);

// The filter compared another way with the rating it has: a range starts from it and ends at
// five stars. With no rating yet it starts above none, or below five stars.
function compared(rating, to) {
  const [first = to === 2 ? 10 : 0, high = 10] = rating ? halves(rating) : [];
  return [null, { Above: { halves: first } }, { Below: { halves: first } }, { Between: { low: first, high } }][to];
}

// A rating as a chip draws it: its stars, or an empty one for none.
function stars(count) {
  const row = el("span", "filter-stars");
  for (let left = count; left > 0; left -= 2) row.append(icon(left === 1 ? "rufin-star-half-symbolic" : "rufin-starred-symbolic"));
  if (!count) row.append(icon("rufin-star-outline-symbolic"));
  return row;
}

// The ratings a list keeps as a chip shows them: how they are compared, then the stars.
function ratingLabel(rating) {
  const label = el("span", "filter-rating-label");
  const [first, second] = halves(rating);
  if (rating.Between) label.append(stars(first), tr("to"), stars(second));
  else label.append(shown.comparisons[operator(rating)], stars(first));
  return label;
}

// Fills `host` with the stars of `rating`: the one it compares with, or a range's two, each
// picked as stars are everywhere. `change` takes the filter a pick makes.
function ratingFields(host, rating, change) {
  const field = (count, second) =>
    ratingRow({
      rating: count,
      half: true,
      set: (next) => {
        rating = rating.Between ? { Between: { ...rating.Between, [second ? "high" : "low"]: next } } : { [Object.keys(rating)[0]]: { halves: next } };
        return change(rating);
      },
    });
  const [first, second] = rating ? halves(rating) : [];
  host.replaceChildren(...(!rating ? [] : rating.Between ? [field(first, false), el("span", "smart-unit", tr("to")), field(second, true)] : [field(first, false)]));
}

// A rating's picker, which its row and its chip open: how it is compared, as a smart
// playlist's rule compares it, then the stars.
function ratingPicker() {
  const box = el("div", "filter-rating-picker");
  const select = el("select");
  select.setAttribute("aria-label", tr("Rating"));
  shown.comparisons.forEach((title, index) => select.append(new Option(title, index)));
  const fields = el("div", "filter-rating-fields");
  let rating = shown.set.rating;
  select.value = String(operator(rating));
  const change = (next) => {
    rating = next;
    return apply({ ...shown.set, rating });
  };
  const fill = () => ratingFields(fields, rating, change);
  select.addEventListener("change", () => {
    run(() => change(compared(rating, Number(select.value))));
    if (!rating) $("filter-chip-menu").hidePopover();
    fill();
  });
  fill();
  box.append(select, fields);
  return box;
}

// Opens a filter's own picker under its chip, or under its row in the popover.
function openChip(anchor, kind, align = "start") {
  if (kind === "Genre") return run(() => openGenres(anchor, "start"));
  const menu = $("filter-chip-menu");
  menu.replaceChildren(kind === "Year" ? years() : kind === "Rating" ? ratingPicker() : choices($({ Added: "filter-added", Fidelity: "filter-fidelity" }[kind])));
  menu.setAttribute("aria-label", document.querySelector(`#filter-popover [data-filter="${kind}"] .pref-label`).textContent.trim());
  openAt(menu, anchor, align);
}

const still = () => document.documentElement.classList.contains("reduce-motion");

// Shows the filters a page's fragment names: the rows the page offers and their values, and
// the chips of the ones that are on. A chip that is new arrives, and so do the rows of a
// read that a filter changed.
function showFilters(info) {
  const before = shown.chips.map((chip) => chip.kind);
  shown = info;
  const { support, set, chips } = info;
  // Filter shows where the page offers a filter; the order's own button stands in elsewhere.
  $("filter-button").hidden = !Object.values(support).some(Boolean);
  $("filter-button").classList.toggle("on", chips.length > 0);
  for (const row of document.querySelectorAll("#filter-popover [data-filter]")) row.hidden = !support[offers[row.dataset.filter]];
  for (const group of [$("filter-switches"), $("filter-values")]) group.hidden = !group.querySelector("[data-filter]:not([hidden])");
  $("filter-favorites").checked = set.favorites;
  $("filter-downloaded").checked = set.downloaded;
  $("filter-videos").checked = set.videos;
  $("filter-genre").firstElementChild.textContent = set.genres.length ? set.genres.join(", ") : tr("Any");
  $("filter-year-from").value = set.year_from ?? "";
  $("filter-year-to").value = set.year_to ?? "";
  // The Rating row shows the ratings kept as their chip does, read out as core words them.
  const rated = chips.find((chip) => chip.kind === "Rating");
  $("filter-rating").firstElementChild.replaceChildren(set.rating ? ratingLabel(set.rating) : tr("Any"));
  $("filter-rating").setAttribute("aria-label", rated ? rated.label : tr("{filter}: {value}", { filter: tr("Rating"), value: tr("Any") }));
  $("filter-save").hidden = !info.savable;
  $("filter-added").value = set.added_days ?? "";
  $("filter-fidelity").value = set.fidelity ?? "";
  $("filter-chips").classList.toggle("open", chips.length > 0);
  // The last chips stay while their row closes over them.
  if (chips.length)
    $("filter-chip-list").replaceChildren(
      ...chips.map((chip) => {
        const node = el("span", "filter-chip");
        if (!before.includes(chip.kind)) node.classList.add("arriving");
        // A switch has nothing to pick: its chip only turns it off.
        const toggle = chip.kind === "Favorites" || chip.kind === "Downloaded";
        const remove = () => {
          node.classList.add("leaving");
          setTimeout(() => run(() => apply(without(shown.set, chip.kind))), still() ? 0 : 110);
        };
        const label = toggle ? el("span", "filter-chip-label", chip.label) : button(chip.label, () => openChip(node, chip.kind), null, "filter-chip-label");
        // A rating shows as stars, and is read as core words it.
        if (chip.kind === "Rating") {
          label.replaceChildren(ratingLabel(set.rating));
          label.setAttribute("aria-label", chip.label);
        }
        node.append(
          label,
          button(tr("Remove"), remove, "rufin-window-close-symbolic"),
        );
        return node;
      }),
      button(tr("Reset"), () => apply(none), null, "filter-reset"),
    );
  if (changing) {
    changing = false;
    const content = $("content");
    content.classList.remove("filtered");
    void content.offsetWidth;
    content.classList.add("filtered");
  }
}

// `change` reads the page again with the filters it is given; `keep` opens Save for the
// page with the chips it shows.
function initFilters(change, keep) {
  save = keep;
  apply = (filters) => {
    changing = true;
    change(filters);
  };
  $("filter-button").addEventListener("click", () => {
    if ($("filter-popover").matches(":popover-open")) $("filter-popover").hidePopover();
    else openPopup($("filter-popover"), $("filter-button"), "end");
  });
  $("filter-popover").addEventListener("toggle", (event) => $("filter-button").setAttribute("aria-expanded", String(event.newState === "open")));
  $("filter-genre-menu").addEventListener("toggle", (event) => $("filter-genre").setAttribute("aria-expanded", String(event.newState === "open")));
  const set = (change) => run(() => apply({ ...shown.set, ...change }));
  $("filter-favorites").addEventListener("change", (event) => set({ favorites: event.target.checked }));
  $("filter-downloaded").addEventListener("change", (event) => set({ downloaded: event.target.checked }));
  $("filter-videos").addEventListener("change", (event) => set({ videos: event.target.checked }));
  for (const id of ["filter-year-from", "filter-year-to"])
    $(id).addEventListener("change", () => set({ year_from: year("filter-year-from"), year_to: year("filter-year-to") }));
  $("filter-added").addEventListener("change", (event) => set({ added_days: Number(event.target.value) || null }));
  $("filter-fidelity").addEventListener("change", (event) => set({ fidelity: event.target.value || null }));
  $("filter-rating").addEventListener("click", () => {
    if ($("filter-chip-menu").matches(":popover-open")) $("filter-chip-menu").hidePopover();
    else openChip($("filter-rating"), "Rating", "end");
  });
  // A list with a filter on can be kept among the pins.
  $("filter-save").addEventListener("click", () => {
    $("filter-popover").hidePopover();
    save(shown);
  });
  $("filter-genre").addEventListener("click", () => {
    if ($("filter-genre-menu").matches(":popover-open")) $("filter-genre-menu").hidePopover();
    else run(openGenres);
  });
  $("filter-genre-search").addEventListener("input", () => {
    clearTimeout(genreTimer);
    genreTimer = setTimeout(() => run(loadGenres), 150);
  });
}

export { initFilters, showFilters };
