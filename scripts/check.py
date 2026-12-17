#!/usr/bin/env python3
"""Builds Rufin and runs it for a check: the GTK client in headless mutter, which the commands below
drive, or with `start --headless` the headless runtime. `rufin` sends either one commands, `api`
calls the HTTP API. One isolated run per agent session (its own D-Bus, PipeWire, accessibility bus,
compositor and XDG folders), so it never meets the desktop, a running Rufin or another session.
Playback is silent. Coordinates are screenshot pixels; the window fills the screen.

A run plays on its own copy of the development app's profile (rufin.devel, or the checkout's
.local/profile as `just run` uses it): the library, settings and covers, with sources still
signed in. The copy is silent and sends nothing out: no notifications, scrobbling, online lookups,
rooms or keyring. The first start makes it and later starts and stops keep it, with what a check
set up; `start --fresh` makes a new one. Without a development profile a run starts empty.

Of the host's sound cards the app sees only the kernel's loopback card, when it is loaded
(`modprobe snd-aloop`): the one output it can hold for bit-perfect playback. What it plays there is
heard nowhere; scripts/loopback-capture.py records it and compares it with the file.

With the development container set up (`just container setup`), the build and the run happen in it;
then `shot` and `film` write only inside the checkout (.local/tmp, say). Otherwise the host needs
mutter, pipewire, wireplumber, at-spi2-core, dbus-run-session, bubblewrap and PyGObject with
GStreamer, Atspi and Gdk 4, and pipewire-pulse for the loopback card. Without mutter the GTK run uses
GTK's Broadway backend (gtk4-broadwayd) instead: `start` prints an address to open in a browser,
where you look and click; shot, tree, click and the other input commands need mutter. Broadway draws
differently, so a check of the look needs a mutter run or the user's confirmation.

check.py start [--headless] [--web] [--fresh] [--store PATH] [--size 1280x800] [--screen 1280x1000]
               [--text-scale 1.5] [--orca] [--binary PATH] [--fatal-criticals]
                       builds the app (not with --binary) and returns once the window has drawn;
                       --headless returns once the API answers. A headless run, and a GTK run with
                       --web, print the browser controller's address, already signed in; `api`
                       goes through it. --store copies that Store instead of the development one.
                       --fatal-criticals aborts the app on a GLib critical
check.py restart         build again and relaunch the app on the same profile
check.py shot FILE [--crop X,Y,WxH]   PNG of the screen or of one rectangle, taken once it stops
                       repainting: no sleep needed before it
check.py tree [TEXT]     the widgets on screen, one line each: role 'name' x,y; TEXT filters. A control
                       shown as '' has no name for a screen reader (popover menu rows aside).
                       x,y is where the toolkit says the widget is, which can be 15 px off the pixels
check.py click LABEL | X Y [left|right|middle] [--double]
                       LABEL is a widget's name or tooltip as `tree` prints it, in any letter case,
                       pressed at that x,y: sure for rows and buttons, checked with a shot for icons.
                       GTK popover menu rows have no names: open the menu, then go by a shot
check.py film DIR X Y [--seconds 0.8]   click, then save every frame of the animation that follows
check.py move X Y        hover            check.py drag X1 Y1 X2 Y2
check.py scroll X Y N    N wheel steps, negative is up
check.py type TEXT       check.py key ctrl+f Escape Return Tab Down ctrl+comma ...   (GDK key names)
check.py rufin ARGS...   the app's own command line against this run, headless or not: `rufin next`,
                       `rufin status --json`, `rufin track.flac`; exits as it does
check.py api METHOD PATH [JSON | @FILE]
                       calls the run's API signed in and prints the reply; `api GET /api` lists
                       every route and its payload. A reply that is not text (an image) is saved in
                       the run's folder and its path printed; a JSON string "@base64:PATH" in the
                       body is sent as that file's base64, as uploads take it
check.py wait-scan [SECONDS]   returns once the app's source work is idle; fails on its error
check.py attach PORT TOKEN     a signed-in address and `api` for a Rufin already listening on
                       127.0.0.1:PORT, such as the emulator's (`scripts/emu.py controller`)
check.py log [N]         the app's last log lines
check.py speech [N]      after `start --orca`: the last lines the Orca screen reader would have spoken
                       (it runs silently); move focus with `key Tab` or a click, then read them
check.py stop
--run NAME picks a run (default: this Claude session's). A run's files are in .local/tmp/check/NAME of
the checkout: app.log, compositor.log, and profile/ with the app's XDG folders.
"""
import argparse, base64, hashlib, http.client, http.server, json, os, pathlib, shutil, signal, socket
import re, socketserver, sqlite3, subprocess, sys, tempfile, threading, time, tomllib, urllib.parse


def git(*args):
    return subprocess.run(["git", "rev-parse", *args], capture_output=True, text=True).stdout.strip()


# The checkout the command runs in: a session workspace builds and runs its own app. Settings and
# runs belong to the main checkout, which every workspace shares.
CHECKOUT = pathlib.Path(git("--show-toplevel") or ".").resolve()
MAIN = pathlib.Path(git("--path-format=absolute", "--git-common-dir") or CHECKOUT / ".git").parent
RUNS = CHECKOUT / ".local/tmp/check"
CONTAINER = MAIN / ".local/container/enabled"
RUFIN = {"build": [["just", "build"]],
         "run": ["target/debug/rufin"],
         "env": {"GST_PLUGIN_FEATURE_RANK": "fakeaudiosink:max", "RUST_LOG": "info"}}
HEADLESS = {"build": [["just", "build", "headless"]],
            "run": ["target/debug/rufin-controller", "--listen", "127.0.0.1:0"],
            "env": RUFIN["env"] | {"RUFIN_API_TOKEN": "check"}}
# Widgets listed even without a name.
CONTROLS = ("button", "toggle button", "check box", "radio button", "switch", "link", "page tab", "combo box",
            "entry", "slider", "spin button")
MENU = ("menu item", "check menu item", "radio menu item")
PASSIVE = ("label", "image", "grouping", "list", "panel", "dialog", "frame", "table", "tree table")
BUTTONS = {"left": 272, "right": 273, "middle": 274}


DEVEL = "rufin.devel"
XDG = {"config": ("XDG_CONFIG_HOME", ".config"), "data": ("XDG_DATA_HOME", ".local/share"),
       "cache": ("XDG_CACHE_HOME", ".cache"), "state": ("XDG_STATE_HOME", ".local/state")}


def helper_path(name):
    """at-spi2-core's helpers live in libexec on some distributions and lib on others."""
    for folder in ("/usr/libexec", "/usr/lib/at-spi2-core", "/usr/lib", "/usr/lib/at-spi2"):
        if os.access(f"{folder}/{name}", os.X_OK):
            return f"{folder}/{name}"
    raise RuntimeError(f"{name} not found; install at-spi2-core")


def in_container():
    return CONTAINER.exists() and os.environ.get("RUFIN_CONTAINER") != "1"


def loopback():
    """The index of the kernel's loopback sound card (snd-aloop), or None where the run can't open one."""
    cards = pathlib.Path("/proc/asound/cards")
    card = re.search(r"^ *(\d+) \[.*\]: Loopback - ", cards.read_text(), re.M) if cards.exists() else None
    return card[1] if card and os.path.exists(f"/dev/snd/controlC{card[1]}") else None


def one_sound_card():
    """bwrap's command line that leaves the app one of the host's sound cards, the loopback, or none
    without it: what the app plays to a card it holds for itself is heard nowhere."""
    nodes = [str(node) for node in sorted(pathlib.Path("/dev/snd").glob("*C*"))
             if re.fullmatch(rf"\D+C{loopback()}(D\d+[pc]?)?", node.name)]
    return ["bwrap", "--dev-bind", "/", "/", "--tmpfs", "/dev/snd",
            *(part for node in nodes for part in ("--dev-bind", node, node))]


def build(project):
    """Builds the app the project's way, so the window never shows a stale binary."""
    for command in project.get("build", []):
        result = subprocess.run(command, cwd=CHECKOUT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        if result.returncode:
            sys.exit("\n".join(result.stdout.splitlines()[-40:]) + "\nthe build failed; nothing was started")


def devel(kind):
    """One of the development app's own folders: the checkout's .local/profile when it has one, as for
    `just run`."""
    if (CHECKOUT / ".local/profile").is_dir():
        return CHECKOUT / ".local/profile" / kind / DEVEL
    variable, fallback = XDG[kind]
    return pathlib.Path(os.environ.get(variable) or pathlib.Path.home() / fallback) / DEVEL


def toml_value(value):
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, (int, float)):
        return repr(value)
    if isinstance(value, str):
        return json.dumps(value, ensure_ascii=False)
    if isinstance(value, list):
        return "[" + ", ".join(toml_value(item) for item in value) + "]"
    return "{ " + ", ".join(f"{json.dumps(key)} = {toml_value(item)}" for key, item in value.items()) + " }"


def toml_tables(data, prefix=()):
    if prefix:
        yield "[" + ".".join(part if part.isidentifier() else json.dumps(part) for part in prefix) + "]"
    for key, value in data.items():
        if not isinstance(value, dict):
            yield f"{key if key.replace('_', 'a').isalnum() else json.dumps(key)} = {toml_value(value)}"
    yield ""
    for key, value in data.items():
        if isinstance(value, dict):
            yield from toml_tables(value, prefix + (key,))


def copy_devel(profile, store):
    """The run's copy of the development profile: its Store, settings, settings key and covers."""
    data = profile / "data" / DEVEL / "store"
    data.mkdir(parents=True)
    store = pathlib.Path(store) if store else devel("data") / "store/rufin-library.sqlite"
    if store.exists():
        # A backup, not a file copy: the development app may have the Store open.
        source = sqlite3.connect(f"file:{store}?mode=ro", uri=True)
        copy = sqlite3.connect(data / "rufin-library.sqlite")
        source.backup(copy)
        copy.close()
        source.close()
    config = profile / "config" / DEVEL
    config.mkdir(parents=True)
    for name in ("rufin.toml", "state.json"):
        if (devel("config") / name).exists():
            shutil.copy(devel("config") / name, config / name)
    state = json.loads((config / "state.json").read_text()) if (config / "state.json").exists() else {}
    # Source credentials are sealed by the development settings key in the desktop keyring; the copy
    # keeps that key in its own secrets file, so the run never asks for a keyring.
    if any(source.get("credential") for source in state.get("sources", {}).get("configured", [])):
        scope = state.get("secret_scope_id") or ""
        try:
            key = subprocess.run(["secret-tool", "lookup", "application", "Rufin.Devel", "scope", scope,
                                  "namespace", "settings", "kind", "encryption-key"],
                                 capture_output=True, text=True).stdout.strip()
        except FileNotFoundError:
            key = ""
        if key:
            name = f"scope:{scope}:settings:encryption-key" if scope else "settings:encryption-key"
            secrets = os.open(config / "secrets.json", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(secrets, "w") as file:
                json.dump({"format": "config-base64", "secrets": {name: base64.b64encode(key.encode()).decode()}},
                          file)
        else:
            print("the development settings key is not in the keyring (secret-tool), so the run's sources "
                  "cannot sign in", file=sys.stderr)
    cache = profile / "cache" / DEVEL
    cache.mkdir(parents=True)
    # Reflinks make the covers' copy instant and free where the file system has them.
    if (devel("cache") / "covers").exists():
        subprocess.run(["cp", "-r", "--reflink=auto", str(devel("cache") / "covers"), str(cache)], check=True)
    (profile / "state" / DEVEL).mkdir(parents=True)


def set_up(profile, args, size, web_port):
    """What every start sets in the run's copy: silent, sending nothing out, writing no tags, and its
    controller."""
    config = profile / "config" / DEVEL
    choices = tomllib.loads((config / "rufin.toml").read_text()) if (config / "rufin.toml").exists() else {}
    state = json.loads((config / "state.json").read_text()) if (config / "state.json").exists() else {}
    for table, values in {
        "updates": {"automatic": False, "notifications": False},
        "general": {"notifications": False},
        "discord": {"enabled": False},
        "metadata": {"external_lookups": False, "download_artwork_automatically": False},
        "lyrics": {"external": False, "download_automatically": False},
        "privacy": {"secret_storage": "config-file"},
        "web_controller": {"enabled": web_port is not None, "address": "127.0.0.1", "port": web_port or 0},
        # The copy's sources are the real music files: a run never writes tags into them, and
        # analyses only what a check turns on.
        "library": {"write_tags": False},
        "analysis": {"form": "Off"},
    }.items():
        choices.setdefault(table, {}).update(values)
    state.setdefault("playback", {}).update(audio_output="fakeaudiosink", muted=True, volume=0.0)
    state.update(window_width=size[0], window_height=size[1])
    # Test plays never reach real accounts, and the copy never opens or rejoins the development
    # app's room as another listener.
    state["scrobbling_credentials"] = {}
    for name in ("kept_room", "room_identity"):
        state.pop(name, None)
    (config / "rufin.toml").write_text("\n".join(toml_tables(choices)))
    (config / "state.json").write_text(json.dumps(state))
    for name in ("home", "config/wireplumber/wireplumber.conf.d", "config/gtk-4.0"):
        (profile / name).mkdir(parents=True, exist_ok=True)
    shutil.rmtree(profile / "runtime", ignore_errors=True)
    (profile / "runtime").mkdir(mode=0o700)
    # An app that runs git or jj on a real checkout needs the user's ignores, identity and signing.
    for real, link in ((".gitconfig", "home/.gitconfig"), (".config/git", "config/git"), (".config/jj", "config/jj")):
        if (pathlib.Path.home() / real).exists() and not (profile / link).is_symlink():
            (profile / link).symlink_to(pathlib.Path.home() / real)
    # The private PipeWire carries the screen and plays to the loopback sound card; it opens no other
    # device.
    (profile / "config/wireplumber/wireplumber.conf.d/devices.conf").write_text(
        "wireplumber.profiles = { main = { monitor.alsa-midi = disabled, monitor.bluez = disabled, "
        "monitor.bluez-midi = disabled, monitor.v4l2 = disabled, monitor.libcamera = disabled } }\n"
        'monitor.alsa.rules = [ { matches = [ { device.name = "!alsa_card.platform-snd_aloop.0" } ]'
        " actions = { update-props = { device.disabled = true } } } ]\n")
    # Text only, pixels unchanged: Windows at 125-175% before GTK 4.26, or GNOME's Large Text.
    gtk = profile / "config/gtk-4.0/settings.ini"
    if args.text_scale:
        gtk.write_text(f"[Settings]\ngtk-xft-dpi={round(96 * 1024 * args.text_scale)}\n")
    else:
        gtk.unlink(missing_ok=True)


class SignedIn(http.server.BaseHTTPRequestHandler):
    """Forwards to a Rufin's API with a session of its own, so no browser or agent handles the token.
    `target` is the API's (host, port) and `token` returns its access token."""
    protocol_version = "HTTP/1.1"
    target, token, cookie = None, None, []  # cookie: [(cookie header, form token)]

    def log_message(self, *args):
        pass

    def session(self):
        if not self.cookie:
            connection = http.client.HTTPConnection(*self.target, timeout=60)
            connection.request("POST", "/session", body=urllib.parse.urlencode({"token": type(self).token()}),
                               headers={"Content-Type": "application/x-www-form-urlencoded",
                                        "Accept": "application/json"})
            response = connection.getresponse()
            csrf = json.loads(response.read())["csrf"]
            self.cookie.append(("; ".join(value.split(";", 1)[0] for name, value in response.getheaders()
                                          if name.lower() == "set-cookie"), csrf))
        return self.cookie[0]

    def forward(self):
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else None
        headers = {name: value for name, value in self.headers.items()
                   if name.lower() not in ("host", "connection", "accept-encoding", "cookie")}
        for _ in range(2):
            # Writes carry the session's form token too, so `api` and curl can POST like the page does.
            headers["Cookie"], csrf = self.session()
            if not self.headers.get("X-Rufin-CSRF"):
                headers["X-Rufin-CSRF"] = csrf
            connection = http.client.HTTPConnection(*self.target, timeout=120)
            connection.request(self.command, self.path, body=body, headers=headers)
            response = connection.getresponse()
            if response.status != 401:
                break
            # A restarted app no longer knows the session: sign in again.
            response.read()
            self.cookie.clear()
        self.send_response(response.status)
        for name, value in response.getheaders():
            if name.lower() not in ("connection", "transfer-encoding", "content-length", "set-cookie"):
                self.send_header(name, value)
        # Event streams and the page's media stream never end: they pass as they come.
        if response.getheader("Content-Length") is None and response.status == 200:
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            try:
                while chunk := response.read1(4096):
                    self.wfile.write(chunk)
                    self.wfile.flush()
            except OSError:
                pass
            return
        data = response.read()
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PATCH = do_PUT = do_DELETE = forward


def serve_signed_in(folder, target, token):
    """Serves the signed-in address from a background thread and keeps its port in the run's folder."""
    SignedIn.target, SignedIn.token = target, staticmethod(token)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), SignedIn)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    (folder / "signed-in").write_text(str(server.server_address[1]))


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


# ---------------------------------------------------------------- the run, inside its own D-Bus


class Run:
    def __init__(self, folder, options):
        import gi
        gi.require_version("Gio", "2.0")
        gi.require_version("Gst", "1.0")
        gi.require_version("GstVideo", "1.0")
        gi.require_version("GdkPixbuf", "2.0")
        gi.require_version("Gdk", "4.0")
        gi.require_version("Atspi", "2.0")
        from gi.repository import Atspi, Gdk, GdkPixbuf, Gio, GLib, Gst, GstVideo
        self.Atspi, self.Gdk, self.GdkPixbuf, self.GLib = Atspi, Gdk, GdkPixbuf, GLib
        self.Gst, self.GstVideo = Gst, GstVideo
        self.folder, self.options = folder, options
        self.profile = folder / "profile"
        self.helpers, self.app = [], None
        width, height = options["screen"]
        log = open(folder / "compositor.log", "w")

        def helper(*command):
            self.helpers.append(subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT))

        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION)
        helper("pipewire")
        time.sleep(0.3)
        helper("wireplumber")
        if loopback():
            # The app lists its outputs from the audio server, as it does on a desktop.
            helper("pipewire-pulse")
        if options["headless"]:
            self.launch()
            return
        if options["broadway"]:
            helper("gtk4-broadwayd", f":{options['broadway']}")
            self.wait(lambda: not free(8080 + options["broadway"]), 10, "gtk4-broadwayd did not start")
            self.launch()
            return
        # The accessibility bus and its registry, in that order, so the app can register for `tree`.
        helper(helper_path("at-spi-bus-launcher"), "--launch-immediately")
        self.wait(lambda: self.has_name("org.a11y.Bus"), 10, "the accessibility bus did not start")
        helper(helper_path("at-spi2-registryd"))
        address = self.call("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress", None, "(s)")[0]
        accessibility = Gio.DBusConnection.new_for_address_sync(
            address, Gio.DBusConnectionFlags.AUTHENTICATION_CLIENT | Gio.DBusConnectionFlags.MESSAGE_BUS_CONNECTION,
            None, None)
        self.wait(lambda: accessibility.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameHasOwner",
            GLib.Variant("(s)", ("org.a11y.atspi.Registry",)), GLib.VariantType("(b)"), 0, 10000, None)[0],
                  10, "the accessibility registry did not start")
        helper("mutter", "--headless", "--no-x11", "--wayland-display", "gui",
               "--virtual-monitor", f"{width}x{height}")
        self.wait(lambda: self.has_name("org.gnome.Mutter.RemoteDesktop")
                  and pathlib.Path(os.environ["XDG_RUNTIME_DIR"], "gui").exists(), 30, "mutter did not start")
        remote, screen = "org.gnome.Mutter.RemoteDesktop", "org.gnome.Mutter.ScreenCast"
        self.remote = self.call(remote, "/org/gnome/Mutter/RemoteDesktop", remote, "CreateSession", None, "(o)")[0]
        session_id = self.call(remote, self.remote, "org.freedesktop.DBus.Properties", "Get",
                               GLib.Variant("(ss)", (remote + ".Session", "SessionId")), "(v)")[0]
        cast = self.call(screen, "/org/gnome/Mutter/ScreenCast", screen, "CreateSession",
                         GLib.Variant("(a{sv})", ({"remote-desktop-session-id": GLib.Variant("s", session_id)},)),
                         "(o)")[0]
        self.stream = self.call(screen, cast, screen + ".Session", "RecordMonitor",
                                GLib.Variant("(sa{sv})", ("Meta-0", {})), "(o)")[0]
        nodes = []
        self.bus.signal_subscribe(None, screen + ".Stream", "PipeWireStreamAdded", self.stream, None, 0,
                                  lambda *signal: nodes.append(signal[5][0]))
        self.call(remote, self.remote, remote + ".Session", "Start")
        context = GLib.MainContext.default()
        self.wait(lambda: context.iteration(False) or nodes, 10, "no screen stream")
        Gst.init(None)
        self.frame, self.frame_time, self.film = None, 0.0, None
        self.pipeline = Gst.parse_launch(
            f"pipewiresrc path={nodes[0]} always-copy=true ! videoconvert ! video/x-raw,format=RGB ! "
            "appsink name=sink emit-signals=true max-buffers=1 drop=true sync=false")
        self.pipeline.get_by_name("sink").connect("new-sample", self.on_sample)
        self.pipeline.set_state(Gst.State.PLAYING)
        self.wait(lambda: self.frame is not None, 10, "no screen frames")
        self.desktop = self.digest()
        self.launch()
        if options["orca"]:
            # The screen reader, silent here (the private PipeWire has no sound device); its debug
            # log holds every line it would speak.
            env = os.environ | {"WAYLAND_DISPLAY": "gui", "GDK_BACKEND": "wayland"}
            self.helpers.append(subprocess.Popen(["orca", "--debug-file", str(folder / "orca.log")], env=env,
                                                 stdout=log, stderr=subprocess.STDOUT))

    def has_name(self, name):
        return self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
                         "NameHasOwner", self.GLib.Variant("(s)", (name,)), "(b)")[0]

    def call(self, name, path, interface, method, args=None, reply=None):
        return self.bus.call_sync(name, path, interface, method, args,
                                  self.GLib.VariantType(reply) if reply else None, 0, 10000, None)

    def wait(self, ready, seconds, failure):
        end = time.time() + seconds
        while not ready():
            if time.time() > end:
                raise RuntimeError(failure)
            time.sleep(0.05)

    def on_sample(self, sink):
        self.frame, self.frame_time = sink.emit("pull-sample"), time.time()
        if self.film is not None:
            self.film.append(self.frame)
        return self.Gst.FlowReturn.OK

    def digest(self):
        buffer = self.frame.get_buffer()
        ok, data = buffer.map(self.Gst.MapFlags.READ)
        value = hashlib.md5(data.data).digest()
        buffer.unmap(data)
        return value

    def save(self, sample, file, crop=None):
        info = self.GstVideo.VideoInfo.new_from_caps(sample.get_caps())
        buffer = sample.get_buffer()
        ok, data = buffer.map(self.Gst.MapFlags.READ)
        pixels = self.GdkPixbuf.Pixbuf.new_from_bytes(self.GLib.Bytes.new(data.data),
                                                      self.GdkPixbuf.Colorspace.RGB, False, 8,
                                                      info.width, info.height, info.stride[0])
        buffer.unmap(data)
        if crop:
            pixels = pixels.new_subpixbuf(*crop)
        pixels.savev(file, "png", [], [])

    def settle(self, quiet=0.4, limit=4.0):
        end = time.time() + limit
        while time.time() - self.frame_time < quiet and time.time() < end:
            time.sleep(0.05)

    def launch(self):
        env = {key: os.environ[key] for key in ("PATH", "USER", "LOGNAME", "TZ", "LANG", "HOME",
                                                "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
                                                "XDG_STATE_HOME", "XDG_CACHE_HOME", "DBUS_SESSION_BUS_ADDRESS")
               if key in os.environ}
        env.update(WAYLAND_DISPLAY="gui", GDK_BACKEND="wayland", GDK_DEBUG="no-portals", GTK_A11Y="atspi",
                   GIO_USE_VFS="local", **self.options["env"])
        if self.options["broadway"]:
            del env["WAYLAND_DISPLAY"]
            env.update(GDK_BACKEND="broadway", BROADWAY_DISPLAY=f":{self.options['broadway']}")
        if self.options["fatal_criticals"]:
            env["G_DEBUG"] = "fatal-criticals"
        command, status = self.options["run"], None
        if os.path.isdir("/dev/snd"):
            status, child = os.pipe()
            command = [*one_sound_card(), "--json-status-fd", str(child), "--", *command]
        self.app = subprocess.Popen(command, env=env, cwd=self.options["checkout"],
                                    pass_fds=[child] if status else [],
                                    stdout=open(self.folder / "app.log", "w"), stderr=subprocess.STDOUT)
        # bwrap stays as the app's parent and ends with it; signals go to the app.
        self.pid = self.app.pid
        if status:
            os.close(child)
            with os.fdopen(status) as told:
                self.pid = json.loads(told.readline())["child-pid"]
        if self.options["headless"]:
            end = time.time() + 60
            while time.time() < end and self.app.poll() is None:
                listening = [line.split("Rufin API listening on ", 1)[1].strip() for line in
                             (self.folder / "app.log").read_text(errors="replace").splitlines()
                             if "Rufin API listening on " in line]
                if listening:
                    self.options["address"] = listening[0]
                    (self.folder / "address").write_text(listening[0])
                    return
                time.sleep(0.25)
            raise RuntimeError(f"the API did not answer; see {self.folder / 'app.log'}")
        if self.options["broadway"]:
            time.sleep(5)
            if self.app.poll() is not None:
                raise RuntimeError(f"the app exited with {self.app.returncode}; see {self.folder / 'app.log'}")
            return
        # Ready once the window has drawn and holds still (or keeps animating for a while).
        end, drawn = time.time() + 90, None
        while time.time() < end and self.app.poll() is None:
            time.sleep(0.25)
            if drawn is None and self.digest() != self.desktop:
                drawn = time.time()
            if drawn and (time.time() - self.frame_time > 1.5 or time.time() - drawn > 10):
                break
        if self.app.poll() is not None:
            raise RuntimeError(f"the app exited with {self.app.returncode}; see {self.folder / 'app.log'}")
        if drawn is None:
            raise RuntimeError("the window never drew")
        width, height = self.options["screen"]
        # The compositor drops the first press unless the pointer is already over a surface.
        self.move(width // 2, height // 2)
        time.sleep(0.4)

    def widgets(self):
        """(role, name, x, y, small) of every named widget on screen, at the centre GTK reports for it."""
        Atspi = self.Atspi
        width, height = self.options["screen"]
        found = {}

        def walk(node, depth):
            try:
                # GTK only reports changes to listeners, so a cached subtree may be an old page.
                node.clear_cache_single()
                if depth > 1 and not node.get_state_set().contains(Atspi.StateType.SHOWING):
                    return
                name = node.get_name() or node.get_description() or ""
                role = node.get_role_name()
                # A control with no name is listed too: it is on screen, and a screen reader has
                # nothing to say for it.
                component = node.get_component_iface() if name or role in CONTROLS + MENU else None
                if component:
                    box = component.get_extents(Atspi.CoordType.WINDOW)
                    x, y = box.x + box.width // 2, box.y + box.height // 2
                    if box.width > 0 and box.height > 0 and 0 <= x < width and 0 <= y < height:
                        # A menu button and the toggle inside it are one place to click.
                        # A label usually sits in a row larger than itself; a small control has no slack.
                        found[(name, x, y)] = (role, role != "label" and min(box.width, box.height) < 32)
                for index in range(node.get_child_count()):
                    walk(node.get_child_at_index(index), depth + 1)
            except self.GLib.Error:
                pass

        walk(Atspi.get_desktop(0), 0)
        return [(role, name, x, y, small) for (name, x, y), (role, small) in found.items()]

    def locate(self, label):
        named = [widget for widget in self.widgets() if widget[1]]
        matches = ([widget for widget in named if widget[1].lower() == label.lower()]
                   or [widget for widget in named if label.lower() in widget[1].lower()])
        # The row or control wins over the label inside it and the group or list around it.
        matches = [widget for widget in matches if widget[0] not in PASSIVE] or matches
        if len(matches) != 1:
            listing = "\n".join(f"  {role} {name!r} {x},{y}" for role, name, x, y, _ in matches)
            raise RuntimeError(f"{len(matches)} widgets match {label!r}; click one by its x y:\n{listing}" if matches
                               else f"no widget on screen is named {label!r}; check.py tree lists them")
        return matches[0]

    def notify(self, method, signature, *values):
        self.call("org.gnome.Mutter.RemoteDesktop", self.remote, "org.gnome.Mutter.RemoteDesktop.Session",
                  method, self.GLib.Variant(signature, values))

    def move(self, x, y):
        self.notify("NotifyPointerMotionAbsolute", "(sdd)", self.stream, float(x), float(y))

    def button(self, name, down):
        self.notify("NotifyPointerButton", "(ib)", BUTTONS[name], down)

    def keysym(self, value, down):
        self.notify("NotifyKeyboardKeysym", "(ub)", value, down)

    def handle(self, request):
        command = request["command"]
        if command == "running":
            if self.app.poll() is not None:
                raise RuntimeError(f"the app exited with {self.app.returncode}; see {self.folder / 'app.log'}")
            return True
        if self.options["headless"] and command not in ("restart", "stop"):
            raise RuntimeError("a headless run has no screen; send it commands with `check.py rufin`")
        if self.options["broadway"] and command not in ("restart", "stop"):
            raise RuntimeError(f"{command} needs mutter; on Broadway, look and click at {self.options['address']}")
        if command == "shot":
            self.settle()
            self.save(self.frame, request["file"], request.get("crop"))
            return request["file"]
        if command == "tree":
            return "\n".join(f"{role} {name!r} {x},{y}" for role, name, x, y, _ in self.widgets()
                             if request["text"].lower() in name.lower())
        if command == "film":
            self.move(*request["at"])
            time.sleep(0.1)
            self.film = []
            self.button("left", True)
            time.sleep(0.04)
            self.button("left", False)
            time.sleep(request["seconds"])
            frames, self.film = self.film, None
            folder = pathlib.Path(request["file"])
            folder.mkdir(parents=True, exist_ok=True)
            for index, sample in enumerate(frames):
                self.save(sample, str(folder / f"{index:03}.png"))
            return f"{len(frames)} frames in {folder}"
        if self.app.poll() is not None and command not in ("restart", "stop"):
            raise RuntimeError(f"the app exited with {self.app.returncode}; see {self.folder / 'app.log'}")
        if command == "move":
            self.move(*request["at"])
        elif command == "click" and request.get("label"):
            role, name, x, y, small = self.locate(request["label"])
            # A real press, not the accessibility action: popovers only open on input.
            done = self.handle(request | {"label": None, "at": (x, y)})
            return f"{done}: pressed {role} {name!r} at {x},{y}" + (
                "; a small target and GTK's positions are up to 15 px off, so check it took" if small else "")
        elif command == "click":
            self.move(*request["at"])
            time.sleep(0.1)
            for _ in range(2 if request.get("double") else 1):
                self.button(request["button"], True)
                time.sleep(0.04)
                self.button(request["button"], False)
                time.sleep(0.06)
        elif command == "drag":
            x1, y1, x2, y2 = request["path"]
            self.move(x1, y1)
            time.sleep(0.1)
            self.button("left", True)
            for step in range(1, 21):
                self.move(x1 + (x2 - x1) * step / 20, y1 + (y2 - y1) * step / 20)
                time.sleep(0.03)
            time.sleep(0.2)
            self.button("left", False)
        elif command == "scroll":
            self.move(*request["at"])
            time.sleep(0.1)
            steps = request["steps"]
            for _ in range(abs(steps)):
                self.notify("NotifyPointerAxisDiscrete", "(ui)", 0, 1 if steps > 0 else -1)
                time.sleep(0.05)
        elif command == "type":
            for character in request["text"]:
                value = self.Gdk.unicode_to_keyval(ord(character))
                self.keysym(value, True)
                self.keysym(value, False)
                time.sleep(0.02)
        elif command == "key":
            for chord in request["keys"]:
                names = chord.split("+")
                values = [self.Gdk.keyval_from_name({"ctrl": "Control_L", "shift": "Shift_L", "alt": "Alt_L",
                                                     "super": "Super_L"}.get(name.lower(), name)) for name in names]
                if 0xffffff in values:
                    raise RuntimeError(f"unknown key in {chord}")
                for value in values:
                    self.keysym(value, True)
                for value in reversed(values):
                    self.keysym(value, False)
                time.sleep(0.05)
        elif command == "restart":
            if self.app.poll() is None:
                os.kill(self.pid, signal.SIGTERM)
                self.app.wait(15)
            self.launch()
        elif command == "stop":
            self.stop()
            return "stopped"
        time.sleep(0.25)
        return "ok"

    def stop(self):
        processes = ([self.app] if self.app else []) + self.helpers[::-1]
        runtime = os.environ["XDG_RUNTIME_DIR"]
        for process in processes:
            if process.poll() is None:
                os.kill(self.pid if process is self.app else process.pid, signal.SIGTERM)
        for process in processes:
            try:
                process.wait(10)
            except subprocess.TimeoutExpired:
                process.kill()
        shutil.rmtree(runtime, ignore_errors=True)
        os._exit(0)


def serve(folder):
    """The run's controller: started inside `dbus-run-session`, answers the CLI on ctl.sock."""
    options = json.loads((folder / "options.json").read_text())
    if options.get("attach"):
        port, token = options["attach"]
        serve_signed_in(folder, ("127.0.0.1", port), lambda: token)
        (folder / "ready").write_text("")
        return threading.Event().wait()
    # Socket paths are limited to 108 bytes, which a deep checkout's run folder can exceed.
    os.environ["XDG_RUNTIME_DIR"] = tempfile.mkdtemp(prefix="rufin-check-")
    (folder / "runtime").write_text(os.environ["XDG_RUNTIME_DIR"])
    # The run's own session bus, which the app's single instance is on: a command line sent on
    # another bus reaches the app on the desktop.
    (folder / "bus").write_text(os.environ["DBUS_SESSION_BUS_ADDRESS"])
    try:
        run = Run(folder, options)
    except Exception as error:
        (folder / "failed").write_text(str(error))
        raise
    if options["headless"]:
        address = urllib.parse.urlsplit("//" + options["address"].removeprefix("http://"))
        serve_signed_in(folder, (address.hostname, address.port), lambda: options["env"]["RUFIN_API_TOKEN"])
    elif options["web_port"]:
        # The GTK app keeps the token it made for its controller in the profile's secrets file.
        secrets = folder / "profile/config" / DEVEL / "secrets.json"
        serve_signed_in(folder, ("127.0.0.1", options["web_port"]), lambda: base64.b64decode(next(
            value for name, value in json.loads(secrets.read_text())["secrets"].items()
            if name.endswith("web-controller:token"))).decode())
    lock = threading.Lock()

    class Control(socketserver.StreamRequestHandler):
        def handle(self):
            request = json.loads(self.rfile.readline())
            with lock:
                try:
                    reply = {"ok": True, "out": run.handle(request)}
                except Exception as error:
                    reply = {"ok": False, "out": str(error)}
            self.wfile.write(json.dumps(reply).encode() + b"\n")

    server = socketserver.UnixStreamServer(str(folder / "ctl.sock"), Control)
    (folder / "ready").write_text("")
    server.serve_forever()


# ---------------------------------------------------------------- the CLI


def request(folder, **body):
    with socket.socket(socket.AF_UNIX) as connection:
        connection.settimeout(150)
        try:
            connection.connect(str(folder / "ctl.sock"))
        except OSError:
            sys.exit(f"no run in {folder}; start one")
        connection.sendall(json.dumps(body).encode() + b"\n")
        reply = json.loads(connection.makefile().readline() or '{"ok": false, "out": "the run ended"}')
    if not reply["ok"]:
        sys.exit(reply["out"])
    return reply["out"]


def profile_env(profile):
    """The folders that make a run its own, for the app and for commands sent to it."""
    return dict(HOME=str(profile / "home"), XDG_RUNTIME_DIR=str(profile / "runtime"),
                XDG_CONFIG_HOME=str(profile / "config"), XDG_DATA_HOME=str(profile / "data"),
                XDG_STATE_HOME=str(profile / "state"), XDG_CACHE_HOME=str(profile / "cache"))


def rufin(folder, arguments):
    """Runs the app's command line with the run's folders, so it reaches the run's app. A run whose app
    is gone refuses: the command line would then reach the app on the desktop."""
    request(folder, command="running")
    options = json.loads((folder / "options.json").read_text())
    bus = folder / "bus"
    if not bus.exists():
        sys.exit("this run has no bus of its own: start it again, so the command cannot reach the desktop's app")
    env = profile_env(folder / "profile") | {"XDG_RUNTIME_DIR": (folder / "runtime").read_text(),
                                            "DBUS_SESSION_BUS_ADDRESS": bus.read_text()}
    # argparse keeps the `--` that separates the app's arguments from check.py's.
    command = [options["run"][0], *arguments[arguments[:1] == ["--"]:]]
    if in_container():
        command = [str(CHECKOUT / "scripts/container"), "run", "check", "env",
                   *(f"{key}={value}" for key, value in env.items()), *command]
        env = {}
    # The command takes this process's place, so its exit code and a signal meant for it are its own.
    os.execvpe(command[0], command, os.environ | env)


def end(folder):
    """Stops a run's whole process group; its profile and logs stay."""
    pid = folder / "pid"
    if pid.exists():
        group = int(pid.read_text())
        if (folder / "ctl.sock").exists():
            try:
                request(folder, command="stop")
            except SystemExit:
                pass
        for _ in range(50):
            try:
                os.killpg(group, 0)
            except ProcessLookupError:
                break
            time.sleep(0.1)
        else:
            os.killpg(group, signal.SIGKILL)
        pid.unlink()
    for name in ("ctl.sock", "ready", "failed", "signed-in"):
        (folder / name).unlink(missing_ok=True)


def free(port):
    with socket.socket() as probe:
        return probe.connect_ex(("127.0.0.1", port)) != 0


def start(folder, args):
    project = HEADLESS if args.headless else RUFIN
    if not args.binary:
        build(project)
    end(folder)
    folder.mkdir(parents=True, exist_ok=True)
    for entry in folder.iterdir():
        if entry.name != "profile":
            shutil.rmtree(entry) if entry.is_dir() else entry.unlink()
    profile = folder / "profile"
    if args.fresh or args.store or not profile.is_dir():
        shutil.rmtree(profile, ignore_errors=True)
        copy_devel(profile, args.store)
    size = tuple(int(part) for part in args.size.split("x"))
    # The API's port stays the same across restarts, so the signed-in address keeps reaching it.
    port = free_port() if args.headless or args.web else None
    set_up(profile, args, size, None if args.headless else port)
    screen = tuple(int(part) for part in args.screen.split("x")) if args.screen else size
    command = list(project["run"])
    if args.headless:
        command[-1] = f"127.0.0.1:{port}"
    if args.binary:
        command[0] = args.binary
    if "/" in command[0]:
        command[0] = str((CHECKOUT / command[0]).resolve())
    options = dict(size=size, screen=screen, run=command, checkout=str(CHECKOUT), built=not args.binary,
                   env={key: os.environ.get(key, str(value)) for key, value in project["env"].items()},
                   fatal_criticals=args.fatal_criticals, orca=args.orca, broadway=None, headless=args.headless,
                   web_port=None if args.headless else port)
    if not args.headless and not in_container() and not shutil.which("mutter"):
        # Broadway serves display :N at port 8080 + N.
        display = next(number for number in range(1, 90) if free(8080 + number))
        options.update(broadway=display, address=f"http://127.0.0.1:{8080 + display}")
    (folder / "options.json").write_text(json.dumps(options))
    env = {key: os.environ[key] for key in ("PATH", "USER", "LOGNAME", "TZ", "LANG") if key in os.environ}
    env.update(profile_env(profile))
    serve = ["dbus-run-session", "--", sys.executable, "-I", __file__, "_serve", str(folder)]
    if in_container():
        # The run lives as long as this container; its socket is in the checkout both sides share.
        serve = [str(CHECKOUT / "scripts/container"), "run", "check", "env",
                 *(f"{key}={value}" for key, value in env.items() if key.startswith(("HOME", "XDG_"))),
                 "dbus-run-session", "--", "python3", "-I", __file__, "_serve", str(folder)]
        env = os.environ.copy()
    launch(folder, serve, env)
    signed_in = (f"; the browser controller, signed in: http://127.0.0.1:{(folder / 'signed-in').read_text()}/"
                 if (folder / "signed-in").exists() else "")
    if args.headless:
        return print(f"send commands with `check.py rufin ...` and `check.py api ...`{signed_in}; "
                     f"log {folder / 'app.log'}")
    print(f"running {size[0]}x{size[1]}; send commands with `check.py rufin ...`{signed_in}; "
          f"app log {folder / 'app.log'}")
    if options["broadway"]:
        print(f"mutter is not installed, so this run uses Broadway: open {options['address']} in a browser to "
              "look and click; a check of the look needs a mutter run or the user's confirmation")


def launch(folder, command, env):
    """Runs the run's own process in a process group of its own and returns once it is ready."""
    process = subprocess.Popen(command, env=env, cwd=folder, stdin=subprocess.DEVNULL,
                               stdout=open(folder / "session.log", "w"), stderr=subprocess.STDOUT,
                               start_new_session=True)
    (folder / "pid").write_text(str(process.pid))
    while not (folder / "ready").exists():
        if (folder / "failed").exists() or process.poll() is not None:
            reason = (folder / "failed").read_text() if (folder / "failed").exists() else "see session.log"
            end(folder)
            sys.exit(f"start failed: {reason} (logs in {folder})")
        time.sleep(0.2)


def attach(folder, port, token):
    end(folder)
    shutil.rmtree(folder, ignore_errors=True)
    folder.mkdir(parents=True)
    (folder / "options.json").write_text(json.dumps({"attach": [port, token]}))
    launch(folder, [sys.executable, "-I", __file__, "_serve", str(folder)], os.environ)
    print(f"signed in: http://127.0.0.1:{(folder / 'signed-in').read_text()}/; `check.py --run {folder.name} api ...` "
          "calls it")


def api(folder, method, path, body=None):
    """One request through the run's signed-in address; returns (status, text)."""
    if not (folder / "signed-in").exists():
        sys.exit(f"no signed-in address in {folder}: start a headless run, a GTK run with --web, or attach")
    if body and body.startswith("@"):
        body = pathlib.Path(body[1:]).read_text()
    if body and "@base64:" in body:
        def inline(value):
            if isinstance(value, dict):
                return {key: inline(item) for key, item in value.items()}
            if isinstance(value, list):
                return [inline(item) for item in value]
            if isinstance(value, str) and value.startswith("@base64:"):
                return base64.b64encode(pathlib.Path(value[8:]).read_bytes()).decode()
            return value
        body = json.dumps(inline(json.loads(body)))
    connection = http.client.HTTPConnection("127.0.0.1", int((folder / "signed-in").read_text()), timeout=600)
    # A page token goes in a path as it is: what a URL cannot carry is percent-encoded.
    path = urllib.parse.quote(path, safe="/?&=%:,+@!$'()*;~")
    connection.request(method.upper(), path, body=body.encode() if body else None,
                       headers={"Content-Type": "application/json"} if body else {})
    response = connection.getresponse()
    kind = response.getheader("Content-Type", "")
    data = response.read()
    if not data or kind.startswith("text/") or "json" in kind:
        return response.status, data.decode(errors="replace")
    reply = folder / f"reply.{kind.split('/')[-1].split(';')[0] or 'bin'}"
    reply.write_bytes(data)
    return response.status, json.dumps({"file": str(reply), "content_type": kind, "bytes": len(data)})


def wait_scan(folder, seconds):
    """Idle twice in a row, a second apart, so a scan a request just started is not missed."""
    deadline, idle, text = time.time() + seconds, 0, ""
    while time.time() < deadline:
        status, text = api(folder, "GET", "/api/sources/progress")
        state = json.loads(text) if status == 200 else {}
        if state.get("state") == "failed":
            sys.exit(f"source work failed: {state.get('message')}")
        idle = idle + 1 if state.get("state") == "idle" else 0
        if idle == 2:
            return
        time.sleep(1)
    sys.exit(f"source work still running after {seconds} s: {text}")


def main():
    if sys.argv[1:2] == ["_serve"]:
        return serve(pathlib.Path(sys.argv[2]))
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--run", default=os.environ.get("CLAUDE_CODE_SESSION_ID", "default")[:8])
    commands = parser.add_subparsers(dest="command", required=True)
    begin = commands.add_parser("start")
    begin.add_argument("--headless", action="store_true", help="the headless runtime")
    begin.add_argument("--web", action="store_true", help="a GTK run serves the browser controller too")
    begin.add_argument("--fresh", action="store_true", help="a new copy of the development profile")
    begin.add_argument("--store", help="a new copy with this Store instead of the development one")
    begin.add_argument("--size", default="1280x800")
    begin.add_argument("--screen", help="a screen larger than the window, e.g. 1280x1000")
    begin.add_argument("--text-scale", type=float)
    begin.add_argument("--binary", help="run this executable as it is, instead of building the checkout's app")
    begin.add_argument("--fatal-criticals", action="store_true")
    begin.add_argument("--orca", action="store_true")
    shot = commands.add_parser("shot")
    shot.add_argument("file")
    shot.add_argument("--crop", help="X,Y,WxH: save only that rectangle")
    film = commands.add_parser("film")
    film.add_argument("file")
    film.add_argument("x", type=float)
    film.add_argument("y", type=float)
    film.add_argument("--seconds", type=float, default=0.8)
    click = commands.add_parser("click")
    click.add_argument("target", nargs="+", help="LABEL or X Y, then an optional button")
    click.add_argument("--double", action="store_true")
    move = commands.add_parser("move")
    move.add_argument("x", type=float)
    move.add_argument("y", type=float)
    commands.add_parser("drag").add_argument("path", type=float, nargs=4)
    scroll = commands.add_parser("scroll")
    scroll.add_argument("x", type=float)
    scroll.add_argument("y", type=float)
    scroll.add_argument("steps", type=int)
    commands.add_parser("type").add_argument("text")
    commands.add_parser("key").add_argument("keys", nargs="+")
    commands.add_parser("tree").add_argument("text", nargs="?", default="")
    commands.add_parser("restart")
    commands.add_parser("log").add_argument("lines", type=int, nargs="?", default=40)
    commands.add_parser("speech").add_argument("lines", type=int, nargs="?", default=20)
    commands.add_parser("stop")
    commands.add_parser("rufin").add_argument("arguments", nargs=argparse.REMAINDER)
    call = commands.add_parser("api")
    call.add_argument("method")
    call.add_argument("path")
    call.add_argument("body", nargs="?")
    commands.add_parser("wait-scan").add_argument("seconds", type=int, nargs="?", default=900)
    joined = commands.add_parser("attach")
    joined.add_argument("port", type=int)
    joined.add_argument("token")
    args = parser.parse_args()
    folder = RUNS / args.run
    if args.command == "start":
        return start(folder, args)
    if args.command == "attach":
        return attach(folder, args.port, args.token)
    if args.command == "stop":
        return end(folder)
    if args.command == "rufin":
        return rufin(folder, args.arguments)
    if args.command == "api":
        status, text = api(folder, args.method, args.path, args.body)
        print(text)
        return f"HTTP {status}" if status >= 400 else None
    if args.command == "wait-scan":
        return wait_scan(folder, args.seconds)
    if args.command == "speech":
        spoken = [line.split("SPEECH OUTPUT: '", 1)[1].rsplit("'{", 1)[0] for line in
                  (folder / "orca.log").read_text(errors="replace").splitlines() if "SPEECH OUTPUT: '" in line]
        return print("\n".join(spoken[-args.lines:]))
    if args.command == "log":
        lines = (folder / "app.log").read_text(errors="replace").splitlines()
        return print("\n".join(lines[-args.lines:]))
    body = {key: value for key, value in vars(args).items() if key not in ("run", "command")}
    if args.command == "restart":
        options = json.loads((folder / "options.json").read_text())
        if options["built"]:
            build(HEADLESS if options["headless"] else RUFIN)
    if args.command == "click":
        target = body.pop("target")
        body["button"] = target.pop() if len(target) > 1 and target[-1] in BUTTONS else "left"
        try:
            body["at"] = [float(part) for part in target] if len(target) == 2 else None
        except ValueError:
            body["at"] = None
        if body["at"] is None:
            body["label"] = " ".join(target)
    if "x" in body:
        body["at"] = (body.pop("x"), body.pop("y"))
    if args.command == "shot" and args.crop:
        body["crop"] = [int(part) for part in args.crop.replace("x", ",").split(",")]
    if args.command in ("shot", "film"):
        body["file"] = str(pathlib.Path(args.file).resolve())
    print(request(folder, command=args.command, **body))


if __name__ == "__main__":
    sys.exit(main())
