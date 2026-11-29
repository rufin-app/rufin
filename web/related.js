// The fullscreen player's Related view: the tracks a radio of the playing track would play.
import { $, cover, el, icon, run, tr } from "./ui.js";
import { api, state } from "./connection.js";
import { cardCover, playUris } from "./library.js";

let seed;
let covers = null;

const status = (text) => $("fullscreen-related").replaceChildren(el("p", "related-status", text));

// Lists what is related to the playing track, once for each track.
function showRelated() {
  const uri = state.playback?.current?.track?.uri || null;
  if (uri === seed) return;
  seed = uri;
  covers?.abort();
  covers = new AbortController();
  status(uri ? "" : tr("No related tracks found"));
  if (!uri) return;
  run(async () => {
    let tracks;
    try {
      tracks = (await api(`/related?${new URLSearchParams({ uri })}`)).tracks;
    } catch {
      if (seed === uri) status(tr("Could not load related tracks"));
      return;
    }
    if (seed !== uri) return;
    if (!tracks.length) return status(tr("No related tracks found"));
    $("fullscreen-related").replaceChildren(
      ...tracks.map((track) => {
        const node = el("button", "related-row");
        node.type = "button";
        const picture = el("span", "cover mini");
        picture.append(icon("rufin-symbolic"));
        void cover(picture, cardCover("track", track), covers.signal, track.artwork_previews?.[0]).catch(() => {});
        const text = el("span", "related-text");
        text.append(el("b", "", track.title), el("span", "", track.artist || ""));
        node.append(picture, text);
        node.addEventListener("click", () => run(() => playUris([track.uri])));
        return node;
      }),
    );
  });
}

export { showRelated };
