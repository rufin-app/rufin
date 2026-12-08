import { api } from "./connection.js";
import { tr, openPopup } from "./ui.js";

const $ = (id) => document.getElementById(`logs-${id}`);
const REFRESH_MS = 1000;
const clock = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" });
const started = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const levels = { error: "ERROR", warning: "WARN", debug: "DEBUG", trace: "TRACE" };
let kept = [], cursor = 0, timer, reading = null;

function element(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
}

// A level keeps what is at least as serious; a session's heading stays over its entries.
function shown(entry) {
  if (entry.session) return true;
  const level = document.querySelector('input[name="logs-level"]:checked').value;
  if (level === "warning" && entry.level !== "warning" && entry.level !== "error") return false;
  return level !== "error" || entry.level === "error";
}

function row(entry) {
  const node = element("div", "log-row", "");
  node.dataset.position = entry.position;
  if (entry.session) {
    node.classList.add("log-session");
    const when = started.format(new Date(entry.time_millis));
    node.append(element("span", "log-message", entry.session.cut_short ? `${when} · ${tr("Ended without shutdown")}` : when));
    if (entry.session.build) node.append(element("span", "log-origin", entry.session.build));
    return node;
  }
  if (!entry.level) node.classList.add("log-raw");
  else {
    if (entry.level !== "info") node.classList.add(`log-${entry.level}`);
    const head = element("div", "log-head", "");
    head.append(element("span", "log-time", clock.format(new Date(entry.time_millis))));
    if (levels[entry.level]) head.append(element("span", "log-level", levels[entry.level]));
    head.append(element("span", "log-origin", entry.origin));
    node.append(head);
  }
  if (entry.message) node.append(element("div", "log-message", entry.message));
  if (entry.fields) node.append(element("div", "log-fields", entry.fields));
  return node;
}

function render() {
  const list = $("list");
  list.replaceChildren(...kept.filter(shown).map(row));
  list.scrollTop = list.scrollHeight;
}

async function refresh() {
  const update = await api(`/logs?cursor=${cursor}`);
  const debug = $("debug");
  if (!debug.disabled) debug.checked = update.debug;
  if (update.end === cursor) return;
  const list = $("list");
  const followsTail = list.scrollTop + list.clientHeight >= list.scrollHeight - 24;
  // Entries the log no longer keeps lead the list.
  kept = kept.filter((entry) => entry.position >= update.start).concat(update.entries);
  while (list.firstChild && Number(list.firstChild.dataset.position) < update.start) list.firstChild.remove();
  list.append(...update.entries.filter(shown).map(row));
  cursor = update.end;
  if (followsTail) list.scrollTop = list.scrollHeight;
}

function follow() {
  reading ??= refresh().catch((error) => showStatus(error.message, true)).finally(() => { reading = null; });
  return reading;
}

function showStatus(text, failed = false) {
  $("status").textContent = text;
  $("status").classList.toggle("error", failed);
}

function exportAddress() {
  return `/api/logs/export?system=${$("system").checked}`;
}

async function open() {
  document.getElementById("main-menu").hidePopover();
  kept = [];
  cursor = 0;
  showStatus("");
  $("list").replaceChildren();
  $("dialog").showModal();
  timer = setInterval(follow, REFRESH_MS);
  await follow();
}

export function init() {
  document.getElementById("open-logs").addEventListener("click", () => void open());
  $("dialog").addEventListener("close", () => clearInterval(timer));
  $("debug").addEventListener("change", async () => {
    const debug = $("debug");
    debug.disabled = true;
    try { await api("/logs", "POST", { debug: debug.checked }); showStatus(""); }
    catch (error) { debug.checked = !debug.checked; showStatus(error.message, true); }
    finally { debug.disabled = false; }
  });
  $("system").addEventListener("change", () => { $("system-details").disabled = !$("system").checked; });
  $("system-details").addEventListener("click", async () => {
    try {
      const response = await fetch("/api/logs/system");
      if (!response.ok) throw new Error(tr("Request failed ({status})", { status: response.status }));
      $("system-text").firstElementChild.textContent = await response.text();
      openPopup($("system-text"), $("system-details"), "end");
    } catch (error) { showStatus(error.message, true); }
  });
  for (const input of document.querySelectorAll('input[name="logs-level"]')) input.addEventListener("change", render);
  $("list").addEventListener("click", (event) => {
    if (getSelection().isCollapsed) event.target.closest(".log-row:not(.log-session)")?.classList.toggle("open");
  });
  $("copy").addEventListener("click", async () => {
    try {
      const response = await fetch(exportAddress());
      if (!response.ok) throw new Error(tr("Request failed ({status})", { status: response.status }));
      await navigator.clipboard.writeText(await response.text());
      showStatus(tr("Logs are copied"));
    } catch (error) { showStatus(error.message, true); }
  });
  $("save").addEventListener("click", () => {
    const link = document.createElement("a");
    link.href = exportAddress();
    link.download = "rufin-debug.log";
    link.click();
  });
}
