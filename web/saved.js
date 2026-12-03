// A saved filter: a list as it is filtered, kept among the pins under a name with a picture.
// Save opens the dialog for the page shown; a saved pin's Edit opens it for the pin.
import { $, el, icon, run, tr } from "./ui.js";
import { api, session } from "./connection.js";
import { pictureEditor } from "./picture-edit.js";
import { refreshPins } from "./pins.js";

let saving = null;
let picture = null;
let lifetime = null;

// Opens the dialog for the list `page` names with the filters `chips` show: the saved filter
// `id` with its `name` and picture again, or a new one.
function openSaved({ id = null, name = "", page, title, chips, picture: kept = null }) {
  saving = { id, page };
  lifetime = new AbortController();
  const cover = $("saved-cover");
  const node = cover.querySelector(".cover");
  cover.querySelector(".detail-cover-edit")?.remove();
  const shown = kept ? Object.assign(el("img"), { alt: "", src: kept }) : icon("rufin-filter-symbolic");
  node.replaceChildren(shown);
  picture = pictureEditor({
    node,
    path: `/saved/picture?${new URLSearchParams({ page: JSON.stringify(page) })}`,
    pictures: { chosen: kept ? {} : null, automatic: null, writable: true },
    asIs: [shown],
    signal: () => AbortSignal.any([session.signal, lifetime.signal]),
  });
  cover.append(picture.controls);
  $("saved-dialog").classList.add("editing");
  $("saved-title").textContent = id ? tr("Edit saved filter") : tr("Save filter");
  $("saved-name").value = name;
  $("saved-opens").textContent = title;
  $("saved-chips").replaceChildren(...chips.map((chip) => el("span", "detail-genre-chip", chip.label)));
  $("saved-save").disabled = false;
  $("saved-dialog").showModal();
  $("saved-name").focus();
  // A new one starts with a picture made from what its list shows, and saves once it has it.
  if (!id) {
    const made = picture;
    $("saved-save").disabled = true;
    run(async () => {
      try {
        await made.regenerate();
      } finally {
        if (picture === made) $("saved-save").disabled = false;
      }
    });
  }
}

function initSaved() {
  $("saved-dialog").addEventListener("close", () => {
    lifetime?.abort();
    picture?.restore();
  });
  $("saved-form").addEventListener("submit", (event) => {
    event.preventDefault();
    run(async () => {
      if ($("saved-save").disabled) return;
      $("saved-save").disabled = true;
      try {
        await api("/saved", "POST", { ...saving, name: $("saved-name").value.trim(), picture: await picture?.change() });
        $("saved-dialog").close();
        // A picture alone changes no pin: the pins read again either way.
        await refreshPins();
      } finally {
        $("saved-save").disabled = false;
      }
    });
  });
}

export { initSaved, openSaved };
