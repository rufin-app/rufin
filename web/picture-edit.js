// A playlist's or smart playlist's picture being edited, as GTK's artwork editor: Add image,
// Regenerate and Delete image over its cover. What changes here is sent when the edit saves.
import { cover, el, icon, releaseCovers, run, tr } from "./ui.js";
import { browserHeaders } from "./connection.js";
import { readFile } from "./metadata.js";

// The editor of the picture `node` shows. `path` is the playlist's picture route: GET reads its
// pictures (`pictures`, as it answered), POST makes one anew. `asIs` are the nodes `node` shows
// while nothing changed, or null to show the playlist's own picture; `signal` ends its reads.
function pictureEditor({ node, path, pictures, asIs = null, signal }) {
  // An image added or made here, its address while it shows, and whether the chosen picture goes.
  let picked = null;
  let url = null;
  let unchosen = false;

  const controls = el("div", "detail-cover-edit");
  const add = el("label", "detail-osd");
  const file = el("input");
  file.type = "file";
  file.accept = "image/*";
  file.hidden = true;
  file.addEventListener("change", () => {
    const [chosen] = file.files;
    file.value = "";
    if (!chosen) return;
    picked = chosen;
    unchosen = false;
    show();
  });
  add.append(icon("rufin-document-open-symbolic"), file);
  const osd = (iconName, action) => {
    const button = el("button", "detail-osd");
    button.type = "button";
    button.append(icon(iconName));
    button.addEventListener("click", () => run(action));
    return button;
  };
  const remake = async () => {
    const response = await fetch(`/api${path}`, { method: "POST", headers: browserHeaders(), signal: signal() });
    if (response.status === 204) return;
    if (!response.ok) throw new Error((await response.json().catch(() => ({}))).error || tr("Request failed ({status})", { status: response.status }));
    picked = await response.blob();
    unchosen = false;
    show();
  };
  const regenerate = osd("rufin-view-refresh-symbolic", remake);
  const remove = osd("rufin-user-trash-symbolic", () => {
    // Without the image picked here the playlist shows its chosen picture again, so both go.
    picked = null;
    unchosen = !!pictures.chosen;
    show();
  });
  remove.classList.add("detail-picture-remove");
  for (const [button, label] of [[add, tr("Add image")], [regenerate, tr("Regenerate")], [remove, tr("Delete image")]])
    button.title = button.ariaLabel = label;
  controls.append(add, regenerate, remove);
  controls.hidden = !pictures.writable;

  // The picture: one added or made here, the one the playlist has without its chosen one, or
  // the one it shows now.
  function show() {
    if (url) URL.revokeObjectURL(url);
    url = picked ? URL.createObjectURL(picked) : null;
    const own = unchosen ? pictures.automatic : asIs ? null : (pictures.chosen ?? pictures.automatic);
    if (url) {
      const image = el("img");
      image.alt = "";
      image.src = url;
      node.classList.remove("cover-mosaic");
      node.replaceChildren(image);
    } else if (own) {
      node.classList.remove("cover-mosaic");
      node.replaceChildren(icon("rufin-symbolic"));
      run(() => cover(node, { picture: own.picture }, signal(), own.artwork_previews?.[0]));
    } else if (unchosen || !asIs) node.replaceChildren(icon("rufin-symbolic"));
    else node.replaceChildren(...asIs);
    releaseCovers();
    remove.disabled = !picked && (unchosen || !pictures.chosen);
  }
  show();

  return {
    controls,
    // Makes a picture anew, as Regenerate does.
    regenerate: remake,
    changed: () => !!picked || unchosen,
    // What saving sends as picture, or undefined when it did not change.
    change: async () =>
      picked ? { operation: "upload", data: await readFile(picked) } : unchosen ? { operation: "remove" } : undefined,
    // After a save: the pictures the playlist has now. What shows stays until its page reads.
    saved(now) {
      pictures = now;
      picked = null;
      unchosen = false;
      remove.disabled = !pictures.chosen;
    },
    // The cover as it was, when the edit ends without saving.
    restore() {
      if (url) URL.revokeObjectURL(url);
      if (asIs) node.replaceChildren(...asIs);
    },
  };
}

export { pictureEditor };
