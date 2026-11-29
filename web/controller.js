// Preferences > Controller: the signed-in browsers, and approving a Quick Connect code.
import { api } from "./connection.js";
import { $, el, icon, notice, run, tr } from "./ui.js";

async function refreshSessions() {
  if ($("pref-controller").hidden) return;
  const { sessions } = await api("/controller/sessions");
  $("controller-sessions").replaceChildren(
    ...sessions.map((session) => {
      const row = el("div", "pref-row");
      const label = el("span", "pref-label");
      const name = el("span", "", session.name);
      if (session.current) name.append(" ", el("span", "pref-badge", tr("This browser")));
      label.append(name, el("small", "", session.summary));
      const action = tr(session.current ? "Disconnect" : "Remove device");
      const remove = el("button", "icon-button");
      remove.type = "button";
      remove.title = action;
      remove.setAttribute("aria-label", action);
      remove.append(icon(session.current ? "rufin-application-exit-symbolic" : "rufin-user-trash-symbolic"));
      remove.addEventListener("click", () => {
        if (session.current) {
          $("disconnect").click();
          return;
        }
        const question = `${tr("Remove device?")}\n${tr("{name} will need to sign in again.", { name: session.name })}`;
        if (confirm(question))
          run(async () => {
            await api(`/controller/sessions/${encodeURIComponent(session.id)}`, "DELETE");
            await refreshSessions();
          });
      });
      row.append(label, remove);
      return row;
    }),
  );
}

async function approve(code) {
  const device = await api(`/controller/quick-connect/${encodeURIComponent(code)}`);
  const question = `${tr("Approve this device?")}\n${tr(
    "{name} at {address} will be able to control Rufin and manage your library.",
    device,
  )}`;
  if (!confirm(question)) return;
  await api(`/controller/quick-connect/${encodeURIComponent(code)}`, "POST");
  $("quick-connect-entry").value = "";
  notice(tr("Device approved"));
}

function init() {
  $("quick-connect-approve").addEventListener("submit", (event) => {
    event.preventDefault();
    const code = $("quick-connect-entry").value.replace(/\D/g, "");
    if (code) run(() => approve(code));
  });
}

export { init, refreshSessions };
