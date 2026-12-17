// Renderers by address, as GTK's Privacy & Security has them: UPnP renderers the host reaches
// directly, each as it last reached them, with their Add renderer dialog; and the Casting
// network row beside them.
import { $, el, icon, run, tr } from "./ui.js";
import { api } from "./connection.js";

let texts = {};
let entries = [];

function save(next) {
  entries = next;
  return api("/outputs/renderers", "POST", { entries });
}

function row(renderer) {
  const item = el("div", "pref-row");
  const label = el("span", "pref-label");
  const subtitle = el("small");
  if (renderer.name) subtitle.textContent = `${renderer.entry} · ${renderer.detail || ""}`;
  else if (renderer.error) subtitle.append(el("span", "renderer-unreachable", texts.unreachable));
  else subtitle.textContent = texts.checking;
  label.append(el("span", "", renderer.name || renderer.entry), subtitle);
  const edit = el("button", "icon-button");
  edit.type = "button";
  edit.title = edit.ariaLabel = texts.edit_title;
  edit.append(icon("rufin-document-edit-symbolic"));
  edit.addEventListener("click", () => openDialog(renderer.entry));
  const remove = el("button", "icon-button");
  remove.type = "button";
  remove.title = remove.ariaLabel = tr("Remove");
  remove.append(icon("rufin-user-trash-symbolic"));
  remove.addEventListener("click", () => run(async () => {
    await save(entries.filter((entry) => entry !== renderer.entry));
    await show();
  }));
  item.append(label, edit, remove);
  return item;
}

async function show() {
  const result = await api("/outputs/renderers");
  texts = result.texts;
  entries = result.renderers.map((renderer) => renderer.entry);
  $("pref-renderers-title").textContent = texts.group_title;
  $("pref-renderers-description").textContent = texts.group_description;
  const add = el("button", "pref-row renderer-add");
  add.type = "button";
  add.append(icon("rufin-list-add-symbolic"), el("span", "", texts.add));
  add.addEventListener("click", () => openDialog(null));
  $("pref-renderers").replaceChildren(...result.renderers.map(row), add);
  return result;
}

async function showNetworks() {
  const result = await api("/outputs/networks");
  const select = $("pref-cast-network");
  const option = (value, title) => {
    const node = el("option", "", title);
    node.value = JSON.stringify(value);
    return node;
  };
  select.replaceChildren(option(null, result.automatic), ...result.networks.map((network) => option(network.id, network.title)));
  select.value = JSON.stringify(result.selected ?? null);
}

let editing = null;
let onSaved = null;

// Add renderer, or Edit renderer for `entry`: the address, asked before the dialog closes.
async function openDialog(entry, saved = null) {
  if (!texts.add) await show();
  editing = entry;
  onSaved = saved;
  $("renderer-dialog-title").textContent = entry == null ? texts.add_title : texts.edit_title;
  $("renderer-dialog-prompt").textContent = texts.prompt;
  $("renderer-dialog-label").textContent = texts.address;
  $("renderer-dialog-confirm").textContent = entry == null ? texts.add : texts.save;
  $("renderer-address").value = entry || "";
  note("", false);
  $("renderer-dialog-confirm").disabled = !entry;
  $("renderer-dialog").showModal();
}

function note(text, error) {
  $("renderer-dialog-note").hidden = !text;
  $("renderer-dialog-note").textContent = text;
  $("renderer-dialog-note").classList.toggle("error", error);
}

async function confirm() {
  const entry = $("renderer-address").value.trim();
  if (!entry) return;
  $("renderer-dialog-confirm").disabled = true;
  note(tr("Looking for a renderer at {address}...", { address: entry }), false);
  const next = editing == null ? [...new Set([...entries, entry])] : entries.map((known) => (known === editing ? entry : known));
  await save(next);
  editing = entry;
  const checked = await api("/outputs/renderers/check", "POST", { entry });
  if (!$("pref-renderers").closest("[hidden]")) await show();
  if (checked.error) {
    note(checked.error, true);
    $("renderer-dialog-confirm").disabled = false;
    return;
  }
  $("renderer-dialog").close();
  onSaved?.();
}

function init() {
  $("renderer-address").addEventListener("input", () => {
    const value = $("renderer-address").value.trim();
    $("renderer-dialog-confirm").disabled = !value;
    // A .local name reaches only the renderer's own network: the dialog says so as it is typed.
    const host = value.replace(/^[a-z]+:\/\//i, "").split(/[/:]/)[0].replace(/\.$/, "").toLowerCase();
    note(host.endsWith(".local") ? texts.local_name_warning : "", false);
  });
  // Enter adds, as the dialog's main button does; the form's first button is Cancel.
  $("renderer-address").addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    if (!$("renderer-dialog-confirm").disabled) run(confirm);
  });
  $("renderer-dialog").querySelector("form").addEventListener("submit", (event) => {
    if (event.submitter?.value !== "confirm") return;
    event.preventDefault();
    run(confirm);
  });
  // Shown with the Privacy & Security page.
  new MutationObserver(() => {
    if (!$("pref-privacy").hidden) run(async () => {
      await showNetworks();
      await show();
    });
  }).observe($("pref-privacy"), { attributes: true, attributeFilter: ["hidden"] });
}

export { init, openDialog, show as listRenderers };
