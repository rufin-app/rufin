import { el, icon, run } from "./ui.js";

// The entry or picker values show under, and the list in its dialog: {anchor, list}.
let suggesting = null;

// The anchor's dialog holds the list, so a modal dialog keeps it in reach.
function listFor(anchor) {
  const host = anchor.closest("dialog") ?? document.body;
  let list = host.querySelector(":scope > .smart-suggestions[data-suggestions]");
  if (!list) {
    list = el("div", "smart-suggestions");
    list.dataset.suggestions = "";
    list.popover = "manual";
    list.setAttribute("role", "listbox");
    host.append(list);
  }
  return list;
}

// Values `read(text, signal)` gives under an entry as its text changes; typed text stays the value.
export function bindSuggestions(input, read, pick) {
  let timer = null;
  let request = null;
  const update = () => {
    clearTimeout(timer);
    timer = setTimeout(() => run(async () => {
      request?.abort();
      request = new AbortController();
      const values = await read(input.value, request.signal);
      if (document.activeElement === input) showSuggestions(input, values, null, pick);
    }), 150);
  };
  input.setAttribute("autocomplete", "off");
  input.setAttribute("aria-autocomplete", "list");
  input.addEventListener("input", update);
  input.addEventListener("focus", update);
  input.addEventListener("blur", () => {
    clearTimeout(timer);
    request?.abort();
    if (suggesting?.anchor === input) hideSuggestions();
  });
  input.addEventListener("keydown", (event) => {
    if (suggesting?.anchor !== input) return;
    const items = [...suggesting.list.children];
    const at = items.findIndex((item) => item.classList.contains("active"));
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const next = event.key === "ArrowDown" ? (at + 1) % items.length : at <= 0 ? items.length - 1 : at - 1;
      items.forEach((item, index) => item.classList.toggle("active", index === next));
      items[next]?.scrollIntoView({ block: "nearest" });
    } else if (event.key === "Enter" && at >= 0) {
      event.preventDefault();
      items[at].click();
    }
  });
}

export function suggestingFrom(anchor) {
  return suggesting?.anchor === anchor;
}

export function showSuggestions(anchor, values, current, pick) {
  if (!values.length) return hideSuggestions();
  const list = listFor(anchor);
  if (suggesting && suggesting.list !== list) hideSuggestions();
  suggesting = { anchor, list };
  list.replaceChildren(...values.map((choice) => {
    const item = el("button", "menu-item");
    item.type = "button";
    item.setAttribute("role", "option");
    item.setAttribute("aria-selected", String(choice.value === current));
    item.classList.toggle("active", choice.value === current);
    if (anchor.classList.contains("smart-picker")) item.append(icon("rufin-playlists-symbolic"));
    item.append(el("span", "smart-suggestion-name", choice.name), el("small", "", String(choice.tracks)));
    // The entry keeps focus while a value is picked.
    item.addEventListener("pointerdown", (event) => event.preventDefault());
    item.addEventListener("click", () => {
      hideSuggestions();
      pick(choice);
    });
    return item;
  }));
  if (!list.matches(":popover-open")) list.showPopover();
  const rect = anchor.getBoundingClientRect();
  list.style.minWidth = `${rect.width}px`;
  list.style.left = `${Math.max(8, Math.min(rect.left, innerWidth - list.offsetWidth - 8))}px`;
  list.style.top = `${rect.bottom + list.offsetHeight + 12 <= innerHeight ? rect.bottom + 4 : Math.max(8, rect.top - list.offsetHeight - 4)}px`;
}

export function hideSuggestions() {
  if (suggesting?.list.matches(":popover-open")) suggesting.list.hidePopover();
  suggesting = null;
}

// The list leaves with a click elsewhere, a scroll, Escape or its dialog closing; Escape
// closes the list, not the dialog.
document.addEventListener("pointerdown", (event) => {
  if (suggesting && !suggesting.list.contains(event.target) && !suggesting.anchor.contains(event.target)) hideSuggestions();
});
document.addEventListener("scroll", (event) => {
  if (suggesting && event.target !== suggesting.list) hideSuggestions();
}, true);
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && suggesting) {
    event.preventDefault();
    event.stopPropagation();
    hideSuggestions();
  }
}, true);
document.addEventListener("close", () => hideSuggestions(), true);
