// Rooms: the top bar's button and popover, the room's notices, prompts and chat, and the room's
// part of the queue.
import { api, state } from "./connection.js";
import { showModes } from "./player.js";
import { openIntegrationPage } from "./integrations.js";
import { showMenu } from "./menus.js";
import { $, button, el, notice, openPopup, run, tr } from "./ui.js";

let status = { room: null, notice: null, your_name: "", your_avatar: "", reach: "", joining: false };
let told;
// The request the host's prompt asks about, and the last one answered there.
let asking = null;
let answered = null;
// Chat shows in place of the queue; lines after the last one seen there are unread.
let chatting = false;
let seen = 0;
let fed = "";
// Rufin's avatar sets, fetched when the picker first opens.
let sets = null;

const act = (action) => api("/room", "POST", action);

// A listener's avatar `px` across: the picture they picked where this Rufin has it, else the
// initial of their name.
function avatar(id, name, px) {
  const node = el("span", "room-avatar", name.trim().charAt(0).toUpperCase());
  node.style.setProperty("--avatar", `${px}px`);
  if (!id) return node;
  const image = new Image();
  image.alt = "";
  image.src = `/api/room/avatar?id=${encodeURIComponent(id)}&size=${px * 2}`;
  const shown = () => {
    node.replaceChildren(image);
    node.classList.add("picture");
  };
  if (image.complete && image.naturalWidth) shown();
  else image.addEventListener("load", shown, { once: true });
  return node;
}

// The button that opens the picker, showing the listener's avatar; `name` gives its initial.
function avatarButton(node, name, size) {
  node.type = "button";
  node.className = "rooms-avatar";
  node.title = tr("Choose avatar");
  node.setAttribute("aria-label", tr("Choose avatar"));
  node.setAttribute("aria-haspopup", "dialog");
  node.replaceChildren(avatar(status.your_avatar, name, size));
  node.onclick = () => run(() => pick(node, name));
  return node;
}

// The picker: the listener's initials, then each set's avatars; the current one is marked.
async function pick(anchor, name) {
  const picker = $("rooms-avatar-picker");
  if (picker.matches(":popover-open")) return picker.hidePopover();
  sets ??= await api("/room/avatars");
  const choice = (id, content) => {
    const node = el("button", "rooms-avatar-choice");
    node.type = "button";
    node.setAttribute("aria-pressed", String(id === status.your_avatar));
    node.append(...content);
    node.addEventListener("click", () => {
      picker.hidePopover();
      run(async () => take(await act({ action: "avatar", avatar: id })));
    });
    return node;
  };
  const initials = choice("", [avatar("", name, 48), el("span", "", tr("Initials"))]);
  initials.classList.add("initials");
  picker.replaceChildren(initials, ...sets.flatMap((set) => {
    const grid = el("div", "rooms-avatar-grid");
    grid.append(...set.avatars.map((id) => {
      const node = choice(id, [avatar(id, "", 48)]);
      node.setAttribute("aria-label", id.split("/").pop());
      return node;
    }));
    return [el("h3", "", set.title), grid];
  }));
  openPopup(picker, anchor);
  picker.querySelector('[aria-pressed="true"]')?.focus();
}

// One queue row of a room: how many members have its song, where not all do, and who added it.
function decorate(row, track) {
  row.querySelector(".queue-room")?.remove();
  const room = status.room;
  // A song this library has no copy of: nothing to hear.
  const lacking = track.uri.startsWith("rufin-room:");
  row.classList.toggle("lacking", lacking);
  const artist = row.querySelector(".queue-artist");
  if (lacking && artist) artist.textContent = tr("Not in your library");
  if (!room) return;
  const position = Number(row.dataset.position);
  const members = room.members.length;
  const count = room.counts[position] ?? members;
  const by = room.added_by[position] || "";
  const byAvatar = room.added_by_avatar[position] || "";
  const cell = el("span", "queue-room");
  if (count < members) {
    const have = el("span", "room-have", `${count}/${members}`);
    have.title = tr("{count} of {members} can play this", { count, members });
    cell.append(have);
  }
  if (by) {
    const badge = avatar(byAvatar, by, 22);
    badge.title = tr("Added by {name}", { name: by });
    cell.append(badge);
  }
  row.querySelector(".queue-track")?.after(cell);
}

// Showing the room on Discord gives away how it is reached.
function member(room, member) {
  const row = el("li", "rooms-member");
  const text = el("span", "rooms-member-text");
  text.append(
    el("strong", "", member.name),
    el("small", "", member.sitting_out ? tr("Sitting this one out") : tr("Listening")),
  );
  row.append(member.you ? avatarButton(el("button"), member.name, 28) : avatar(member.avatar, member.name, 28), text);
  if (member.host) row.append(el("span", "rooms-tag", tr("Host")));
  else if (member.you) row.append(el("span", "rooms-tag", tr("You")));
  if (room.hosting && !member.host) {
    const more = button(tr("More actions"), () => showMenu([
      [tr("Make host"), () => act({ action: "handover", member: member.id, leave: false })],
      [tr("Remove from room"), () => act({ action: "remove", member: member.id })],
    ], more), "rufin-view-more-symbolic");
    more.setAttribute("aria-haspopup", "menu");
    row.append(more);
  }
  return row;
}

// The host's prompt for a member's request, one at a time.
function ask(request) {
  const dialog = $("room-request-dialog");
  if (!request) {
    asking = null;
    if (dialog.open) dialog.close();
    return;
  }
  if (request.id === answered) return;
  const values = { name: request.name, count: request.songs };
  $("room-request-title").textContent = request.now
    ? tr("{name} wants to play {count} songs now", values)
    : tr("{name} wants to add {count} songs", values);
  $("room-request-body").textContent = request.now
    ? tr("This replaces the room's queue.")
    : tr("They go at the end of the queue.");
  $("room-request-more").hidden = !request.more;
  $("room-request-more").textContent = tr("{count} more waiting", { count: request.more });
  if (request.id === asking) return;
  asking = request.id;
  dialog.returnValue = "";
  if (!dialog.open) dialog.showModal();
}

function feedLine(line) {
  const row = el("li", "room-line");
  row.classList.toggle("you", line.you);
  row.classList.toggle("activity", line.activity);
  row.classList.toggle("large", line.large);
  if (line.activity) {
    row.textContent = line.text;
    return row;
  }
  const text = el("span", "room-line-text");
  text.append(...linked(line.text));
  if (line.you) {
    row.append(text);
    return row;
  }
  const body = el("span", "room-line-body");
  body.append(el("span", "room-line-name", line.name), text);
  row.append(avatar(line.avatar, line.name, 28), body);
  return row;
}

// A message's http and https addresses as links, which open in a new tab; the rest is text.
function linked(text) {
  return text.split(/(https?:\/\/\S+)/).flatMap((part, index) => {
    if (index % 2 === 0) return part ? [document.createTextNode(part)] : [];
    // Punctuation that closes a sentence is not part of the address.
    const address = part.replace(/[.,!?;:)'"]+$/, "");
    const link = el("a", "", address);
    link.href = address;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    return [link, document.createTextNode(part.slice(address.length))];
  });
}

// Chat shows the room's feed in place of the queue, newest at the bottom.
function showChat(room) {
  chatting &&= !!room;
  $("right-panel").toggleAttribute("data-chat", chatting);
  $("room-chat").hidden = !chatting;
  $("queue-room-queue").setAttribute("aria-pressed", String(!chatting));
  $("queue-room-chat").setAttribute("aria-pressed", String(chatting));
  const feed = room?.feed ?? [];
  const last = feed.at(-1)?.serial ?? 0;
  if (chatting) seen = Math.max(seen, last);
  const unread = feed.filter((line) => !line.you && line.serial > seen).length;
  $("queue-room-unread").hidden = !unread;
  $("queue-room-unread").textContent = unread;
  const key = `${feed.length}:${last}`;
  if (key === fed) return;
  fed = key;
  const list = $("room-feed");
  const bottom = list.scrollHeight - list.scrollTop - list.clientHeight < 40;
  list.replaceChildren(...feed.map(feedLine));
  if (bottom || feed.at(-1)?.you) list.scrollTop = list.scrollHeight;
}

function show() {
  const room = status.room;
  $("rooms-start").hidden = !!room;
  $("rooms-room").hidden = !room;
  $("rooms-count").hidden = !room;
  $("rooms-button").classList.toggle("in-room", !!room);
  $("rooms-button").title = room ? room.name : tr("Rooms");
  $("app").toggleAttribute("data-room", !!room);
  // Only the host clears a room's queue.
  $("clear-queue").disabled = !!room && !room.hosting;
  state.room = room;
  showModes();
  $("queue-room").hidden = !room;
  $("queue-room-switch").hidden = !room;
  if (!room) seen = 0;
  showChat(room);
  ask(room?.request);
  // What the listener just played here can be taken back while the room still can.
  $("queue-room-undo").hidden = !room?.undo;
  if (!room) {
    if ($("room-end-dialog").open) $("room-end-dialog").close();
    if (!$("rooms-name").value) $("rooms-name").value = status.your_name;
    avatarButton($("rooms-avatar"), $("rooms-name").value, 32);
    $("rooms-reach").textContent = status.reach;
    // A join under way is given up from where it was started.
    const joining = status.joining;
    $("rooms-join").textContent = joining ? tr("Cancel") : tr("Join");
    $("rooms-join").disabled = !joining && !$("rooms-invite").value.trim();
    $("rooms-invite").disabled = joining;
    $("rooms-create").disabled = joining;
    return;
  }
  $("rooms-invite").value = "";
  $("rooms-room-reach").textContent = room.reach;
  $("rooms-count").textContent = room.members.length;
  $("rooms-failure").hidden = true;
  $("rooms-room-name").textContent = room.name;
  $("rooms-room-count").textContent = tr("{count} listening", { count: room.members.length });
  $("rooms-new-invite").hidden = !room.hosting;
  $("queue-room-name").textContent = room.name;
  $("queue-room-songs").textContent = tr("You have {have} of {songs} songs", { have: room.have, songs: room.songs });
  $("rooms-leave").lastElementChild.textContent = room.hosting ? tr("End room") : tr("Leave room");
  $("rooms-members").replaceChildren(...room.members.map((each) => member(room, each)));
  $("rooms-control-row").hidden = !room.hosting;
  $("rooms-control").checked = room.control;
  $("rooms-controlled-row").hidden = room.hosting;
  // A room reached on this network only has no link to keep.
  $("rooms-keep-row").hidden = !room.hosting;
  $("rooms-keep-row").classList.toggle("insensitive", room.local_only);
  $("rooms-keep").disabled = room.local_only;
  $("rooms-keep").checked = room.kept;
  $("rooms-keep-row").querySelector("small").textContent = room.local_only
    ? tr("Not for rooms on this network only")
    : tr("Creating a room opens it at this link again");
  $("rooms-starts-row").hidden = !(room.hosting && room.kept);
  $("rooms-starts").checked = room.starts;
}

function take(value) {
  const first = told === undefined;
  status = value;
  show();
  for (const row of document.querySelectorAll("#queue .queue-row")) {
    const uri = row.dataset.uri;
    if (uri !== undefined) decorate(row, { uri });
  }
  const said = status.notice;
  const serial = said?.serial ?? 0;
  if (!first && said && serial !== told) notice(said.text);
  told = serial;
}

// What an action answers shows in the popover while it is open.
async function asked(action) {
  const failure = $("rooms-failure");
  failure.hidden = true;
  try {
    take(await act(action));
  } catch (error) {
    failure.textContent = error.message;
    failure.hidden = false;
  }
}

function init() {
  $("rooms-create").addEventListener("click", () => asked({ action: "create", name: $("rooms-name").value }));
  $("rooms-name").addEventListener("input", () => avatarButton($("rooms-avatar"), $("rooms-name").value, 32));
  const invite = $("rooms-invite");
  const join = () => {
    if (status.joining) return asked({ action: "leave" });
    const link = invite.value.trim();
    if (link) asked({ action: "join", invite: link, name: $("rooms-name").value });
  };
  invite.addEventListener("input", () => {
    $("rooms-join").disabled = !invite.value.trim() && !status.joining;
  });
  invite.addEventListener("keydown", (event) => { if (event.key === "Enter") join(); });
  $("rooms-join").addEventListener("click", join);
  $("rooms-reach-change").addEventListener("click", () => {
    $("rooms-popover").hidePopover();
    openIntegrationPage("iroh_relay");
  });
  $("rooms-copy").addEventListener("click", () =>
    run(async () => {
      await navigator.clipboard.writeText(status.room?.invite || "");
      notice(tr("Copied"));
    }),
  );
  $("rooms-new-invite").addEventListener("click", () => run(() => act({ action: "new_invite" })));
  // A switch asks for its state only when it differs from the room's.
  for (const [id, action, field] of [["rooms-control", "control", "control"], ["rooms-keep", "keep", "kept"], ["rooms-starts", "start", "starts"]])
    $(id).addEventListener("change", () => {
      const on = $(id).checked;
      if (status.room && on !== status.room[field]) run(() => act({ action, on }));
    });
  $("queue-room-undo").addEventListener("click", () => run(() => act({ action: "undo" })));
  // The host ends the room, or hands it to the first other member and leaves.
  $("rooms-leave").addEventListener("click", () => {
    const room = status.room;
    if (!room?.hosting) {
      $("rooms-popover").hidePopover();
      run(() => act({ action: "leave" }));
      return;
    }
    const heir = room.members.find((each) => !each.you);
    $("room-end-handover").hidden = !heir;
    $("room-end-handover").textContent = heir ? tr("Make {name} host and leave", { name: heir.name }) : "";
    $("room-end-handover").value = heir?.id ?? "";
    const dialog = $("room-end-dialog");
    dialog.returnValue = "";
    $("rooms-popover").hidePopover();
    dialog.showModal();
  });
  $("room-end-dialog").addEventListener("close", () => {
    const choice = $("room-end-dialog").returnValue;
    if (choice === "end") run(() => act({ action: "leave" }));
    else if (choice) run(() => act({ action: "handover", member: choice, leave: true }));
  });
  // Allow lets the songs in; any other way of closing the prompt declines them.
  $("room-request-dialog").addEventListener("close", () => {
    if (asking === null) return;
    const request = asking;
    asking = null;
    answered = request;
    const allow = $("room-request-dialog").returnValue === "allow";
    run(() => act({ action: "answer", request, allow }));
  });
  for (const [id, chat] of [["queue-room-queue", false], ["queue-room-chat", true]])
    $(id).addEventListener("click", () => {
      chatting = chat;
      showChat(status.room);
      if (chat) {
        const list = $("room-feed");
        list.scrollTop = list.scrollHeight;
        $("room-message").focus();
      }
    });
  $("room-composer").addEventListener("submit", (event) => {
    event.preventDefault();
    const field = $("room-message");
    const text = field.value.trim();
    if (!text) return;
    run(async () => {
      await act({ action: "say", text });
      field.value = "";
    });
  });
}

// The room as a signed-in session sees it, until that session ends.
function watch(signal) {
  const events = new EventSource("/api/room/events");
  events.addEventListener("room", (event) => take(JSON.parse(event.data)));
  signal.addEventListener("abort", () => events.close(), { once: true });
  run(async () => take(await api("/room")));
}

export { init, decorate, watch };
