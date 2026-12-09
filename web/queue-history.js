// The queue's history: the queues to bring back, shown in the queue's place.
import { api, session } from "./connection.js";
import { $, button, calm, cover, el, icon, run, tr } from "./ui.js";

// The page's reads and covers, while it shows.
let shown = null;

// The page that comes slides in a quarter of the width as it fades in, the one that goes
// fades out; Back runs it the other way. It slows evenly, so the page does not creep its last
// pixels after it looks arrived.
const PAGE_CHANGE = 200;
function turn(from, to, back) {
  const settle = () => {
    for (const animation of [...from.getAnimations(), ...to.getAnimations()]) animation.cancel();
  };
  settle();
  to.hidden = to.inert = false;
  from.inert = true;
  if (calm()) {
    from.hidden = true;
    return;
  }
  const shift = ($("queue-pages").clientWidth / 4) * (back ? -1 : 1);
  const timing = (duration) => ({ duration, easing: "cubic-bezier(0.5, 1, 0.89, 1)", fill: "both" });
  to.animate({ transform: [`translateX(${shift}px)`, "none"] }, timing(PAGE_CHANGE));
  to.animate({ opacity: [0, 1] }, timing((PAGE_CHANGE * 3) / 4));
  from.animate({ opacity: [1, 0] }, timing(PAGE_CHANGE / 4));
  from.animate({ transform: ["none", `translateX(${-shift}px)`] }, timing(PAGE_CHANGE)).finished.then(() => {
    from.hidden = true;
    settle();
  }, () => {});
}

function close() {
  if (!shown) return;
  shown.abort();
  shown = null;
  turn($("queue-history"), $("queue-page"), true);
  $("queue-pages").removeAttribute("data-history");
  $("queue-history-open").focus({ preventScroll: true });
}

async function restore(id) {
  await api("/queue/history/restore", "POST", id);
  close();
}

function text(title, subtitle) {
  const node = el("span", "history-text");
  node.append(el("strong", "", title), el("small", "", subtitle));
  return node;
}

// A past queue, or another device's: the cover of the song it stopped at on a small pile.
function queueRow(row, signal) {
  const node = el("button", "history-row");
  node.type = "button";
  const picture = el("span", "cover");
  picture.append(icon("rufin-symbolic"));
  if (row.track) void cover(picture, row.track.uri, signal, row.track.artwork_previews?.[0]).catch(() => {});
  const pile = el("span", "history-pile");
  pile.append(picture);
  node.append(pile, text(row.title, row.subtitle), el("span", "history-when", row.when));
  node.addEventListener("click", () => run(() => restore(row.id)));
  return node;
}

// A server that keeps a queue: what it keeps, and the two things done with it.
function serverRow(row, group, signal) {
  const node = el("div", "history-row server");
  const picture = el("span", "history-server");
  picture.append(row.image ? Object.assign(el("img", "source-icon"), { alt: "", src: row.image }) : icon(row.icon));
  const open = button(
    tr("Restore queue from server"),
    () => restore({ kind: "server", source: row.source }),
    "rufin-import-symbolic",
  );
  open.disabled = !row.restore;
  const save = button(
    tr("Save queue to server"),
    async () => {
      save.disabled = true;
      try {
        await api("/queue/history/save", "POST", { source: row.source });
      } finally {
        save.disabled = false;
      }
      showServers(group, await api("/queue/history/servers", "GET", undefined, signal), signal);
    },
    "rufin-document-send-symbolic",
  );
  save.disabled = !row.save;
  if (!row.save && row.refusal) save.title = row.refusal;
  node.append(picture, text(row.name, row.subtitle), open, save);
  return node;
}

function showServers(group, rows, signal) {
  group.replaceChildren(...rows.map((row) => serverRow(row, group, signal)));
}

async function open() {
  const page = new AbortController();
  const signal = AbortSignal.any([session.signal, page.signal]);
  const history = await api("/queue/history", "GET", undefined, signal);
  if (shown) return;
  shown = page;
  // A session that ends takes its history with it.
  session.signal.addEventListener("abort", close, { once: true, signal: page.signal });
  const group = (rows) => {
    const node = el("div", "history-group");
    node.append(...rows.map((row) => queueRow(row, signal)));
    return node;
  };
  const servers = el("div", "history-group");
  showServers(servers, history.servers, signal);
  const sections = [
    [tr("On other devices"), group(history.devices)],
    [tr("On servers"), servers],
    [tr("This device"), group(history.queues)],
  ].flatMap(([caption, rows]) => (rows.childElementCount ? [el("h3", "history-caption", caption), rows] : []));
  if (!sections.length) {
    const empty = el("div", "empty");
    empty.append(
      icon("rufin-history-symbolic"),
      el("h2", "", tr("No earlier queues")),
      el("p", "", tr("A queue you replace or clear is kept here.")),
    );
    sections.push(empty);
  }
  $("queue-history-list").replaceChildren(...sections);
  $("queue-history-list").scrollTop = 0;
  $("queue-pages").toggleAttribute("data-history", true);
  turn($("queue-page"), $("queue-history"), false);
  $("queue-history-back").focus({ preventScroll: true });
  // A server's row says what the server keeps once it answered.
  if (history.servers.length)
    showServers(servers, await api("/queue/history/servers", "GET", undefined, signal), signal);
}

function init() {
  $("queue-history-open").addEventListener("click", () => run(open));
  $("queue-history-back").addEventListener("click", close);
}

export { init };
