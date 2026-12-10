#!/usr/bin/env python3
"""Runs an Android emulator without a window and drives Rufin's development build on it. Any command
boots it when it is down, and it shuts itself down after 15 idle minutes. It only ever talks to the
emulator, never to a phone. Rufin's app data there is kept between checks.

It boots the AVD RufinAOSP35, which the first start creates with the SDK's command-line tools; your
only AVD when that one is not there; or the one RUFIN_AVD names. On Linux its GPU runs on the desktop's display, which is taken from the systemd user session
when DISPLAY is unset; no window opens. --crop needs Pillow.

emu.py start            boot it (or find it running); returns once Android is up
emu.py install          build and install Rufin (`just install android emulator`), then open it
emu.py open             bring Rufin to the front, starting it if needed
emu.py shot FILE [--crop X,Y,WxH]   PNG of the screen or of one rectangle, taken once
                        it holds still: no sleep needed before it
emu.py tree [TEXT]      what is on screen, one line each: class 'text' x,y flags; TEXT filters
emu.py tap TEXT | X Y [--long]   tap the element with that text or description, or a point
emu.py swipe X1 Y1 X2 Y2 [MS]    MS defaults to 300
emu.py type TEXT        emu.py key BACK ENTER ...   (Android key names)
emu.py log [N]          Rufin's last logcat lines, or the crash buffer when it is not running
emu.py controller       turns on Rufin's own browser controller there and prints an address for it,
                        already signed in; `check.py --run emulator api ...` calls its API. Run it
                        again after the emulator rebooted or Rufin's data was cleared
emu.py adb ARGS...      any other adb command on the emulator: shell, push, reverse, uninstall ...
The host's loopback is 10.0.2.2 inside the emulator, so a server on the host is a source there.
"""
import argparse, base64, fcntl, http.client, os, pathlib, platform, re, shlex, subprocess, sys, tempfile, time, tomllib
import xml.etree.ElementTree as ElementTree

SDK = pathlib.Path(os.environ.get("ANDROID_HOME") or pathlib.Path.home() / "Android/Sdk")
PACKAGE = "app.rufin.rufin.Devel"
# The emulator Rufin is checked on, and the Android version of its image.
API = 35
AVD = f"RufinAOSP{API}"
PORT = 5556
SERIAL = f"emulator-{PORT}"
ROOT = pathlib.Path(__file__).resolve().parent.parent
# Outside the checkout, so every checkout and agent session sees the same emulator.
STATE = pathlib.Path(os.environ.get("XDG_RUNTIME_DIR") or "/tmp") / "emu"
USED = STATE / "used"
IDLE = 15 * 60


def avd():
    """The AVD to boot: RUFIN_AVD's, else Rufin's own, else the only one there is. With none of
    those, Rufin's own is created."""
    if name := os.environ.get("RUFIN_AVD"):
        return name
    names = subprocess.run([str(SDK / "emulator/emulator"), "-list-avds"], capture_output=True,
                           text=True).stdout.split()
    if AVD in names or len(names) != 1:
        if AVD not in names:
            create_avd()
        return AVD
    return names[0]


def create_avd():
    tools = SDK / "cmdline-tools/latest/bin"
    if not (tools / "avdmanager").exists():
        sys.exit(f"no AVD named {AVD} and no Android command-line tools in {tools} to create it with: "
                 "install them (Android Studio: SDK Manager, SDK Tools), or name an AVD in RUFIN_AVD")
    abi = "arm64-v8a" if platform.machine().lower() in ("arm64", "aarch64") else "x86_64"
    image = f"system-images;android-{API};default;{abi}"
    print(f"creating the emulator {AVD} from {image}", file=sys.stderr)
    # sdkmanager asks about a licence that was not accepted yet, on this terminal.
    subprocess.run([str(tools / "sdkmanager"), "emulator", image], check=True)
    # avdmanager asks whether to make a custom hardware profile.
    subprocess.run([str(tools / "avdmanager"), "create", "avd", "--name", AVD, "--package", image],
                   input="no\n", text=True, check=True, stdout=subprocess.DEVNULL)
    home = pathlib.Path(os.environ.get("ANDROID_AVD_HOME") or pathlib.Path.home() / ".android/avd")
    # Without the host's GPU the emulator exits silently during a cold boot.
    with open(home / f"{AVD}.avd/config.ini", "a") as config:
        config.write("hw.gpu.enabled=yes\nhw.gpu.mode=host\n")


def adb(*args, check=True, binary=False, timeout=120):
    result = subprocess.run([str(SDK / "platform-tools/adb"), "-s", SERIAL, *args],
                            capture_output=True, timeout=timeout)
    if check and result.returncode:
        sys.exit(f"adb {' '.join(args)}: {(result.stderr or result.stdout).decode(errors='replace').strip()}")
    return result.stdout if binary else result.stdout.decode(errors="replace").replace("\r", "")


def booted():
    state = subprocess.run([str(SDK / "platform-tools/adb"), "-s", SERIAL, "shell", "getprop", "sys.boot_completed"],
                           capture_output=True, text=True)
    return state.stdout.strip() == "1"


def touch():
    """Marks the emulator as in use, and says so when another agent session was just using it."""
    STATE.mkdir(mode=0o700, parents=True, exist_ok=True)
    session = os.environ.get("CLAUDE_CODE_SESSION_ID", "")[:8]
    if USED.exists():
        other, age = USED.read_text(), time.time() - USED.stat().st_mtime
        if other and other != session and age < 300:
            print(f"note: session {other} used the emulator {int(age)}s ago; it has one app and one screen",
                  file=sys.stderr)
    USED.write_text(session)


def display():
    """The desktop's X display for the emulator's GPU: agents often run without one of their own."""
    if os.environ.get("DISPLAY") or sys.platform == "darwin":
        return {}
    session = subprocess.run(["systemctl", "--user", "show-environment"], capture_output=True, text=True).stdout
    found = dict(line.split("=", 1) for line in session.splitlines() if "=" in line).get("DISPLAY")
    return {"DISPLAY": found} if found else {}


def start():
    touch()
    # Two commands starting at once share one boot.
    with open(STATE / "lock", "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if booted():
            return
        # Host GPU mode saves snapshots it cannot load back (goldfish_address_space), and the cold boot
        # that follows a failed load dies, so every boot is cold and nothing is saved.
        process = subprocess.Popen([str(SDK / "emulator/emulator"), "-avd", avd(), "-port", str(PORT),
                                    "-no-window", "-no-audio", "-no-snapshot"], env=os.environ | display(),
                                   stdin=subprocess.DEVNULL, stdout=open(STATE / "emulator.log", "w"),
                                   stderr=subprocess.STDOUT, start_new_session=True)
        end = time.time() + 240
        while not booted():
            if process.poll() is not None or time.time() > end:
                process.kill()
                tail = (STATE / "emulator.log").read_text(errors="replace").splitlines()
                errors = [line for line in tail if "ERROR" in line or "FATAL" in line]
                sys.exit("the emulator did not boot:\n" + "\n".join((errors or tail)[-12:]))
            time.sleep(2)
        subprocess.Popen([sys.executable, "-I", __file__, "_watch"], stdin=subprocess.DEVNULL,
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)


def watch():
    """Shuts the emulator down once no command has used it for a while."""
    while booted():
        if time.time() - USED.stat().st_mtime > IDLE:
            adb("emu", "kill", check=False)
            return
        time.sleep(30)


def open_app():
    adb("shell", "monkey", "-p", PACKAGE, "-c", "android.intent.category.LAUNCHER", "1")
    end = time.time() + 20
    while time.time() < end:
        if PACKAGE + "/" in adb("shell", "dumpsys", "activity", "activities", "|", "grep", "topResumedActivity",
                                check=False):
            return
        time.sleep(0.5)
    sys.exit(f"{PACKAGE} did not come to the front; see emu.py log")


def install():
    log = STATE / "install.log"
    with open(log, "w") as output:
        code = subprocess.run(["just", "install", "android", "emulator"], cwd=ROOT, stdout=output,
                              stderr=subprocess.STDOUT, env=os.environ | {"ANDROID_SERIAL": SERIAL}).returncode
    lines = log.read_text(errors="replace").splitlines()
    if code:
        errors = [line for line in lines if re.match(r"e: |error|FAILURE|\* What went wrong", line)]
        sys.exit("\n".join((errors or lines)[-25:]) + f"\ninstall failed; full log {log}")
    adb("shell", "am", "force-stop", PACKAGE)
    open_app()
    print(f"installed and opened {PACKAGE}")


def controller():
    """Rufin's settings there keep secrets in a file instead of the keystore, so its controller token can
    be read, and turn the controller on; the host reaches it through a forwarded port."""
    def app_file(path):
        return adb("shell", "run-as", PACKAGE, "cat", f"files/{path}", check=False)

    text = app_file("config/rufin.toml")
    if "[web_controller]" not in text:
        sys.exit(f"Rufin's settings are not readable; is it installed (emu.py install)? {text.strip()}")
    settings = tomllib.loads(text)
    if settings["privacy"]["secret_storage"] != "config-file" or not settings["web_controller"]["enabled"]:
        adb("shell", "am", "force-stop", PACKAGE)
        text = re.sub(r'(?m)^secret_storage = ".*"$', 'secret_storage = "config-file"', text)
        text = re.sub(r"(?ms)^(\[web_controller\]\n(?:[^\[]*?\n)?)enabled = false$", r"\1enabled = true", text)
        settings = tomllib.loads(text)
        with tempfile.NamedTemporaryFile("w", suffix=".toml") as staged:
            staged.write(text)
            staged.flush()
            adb("push", staged.name, "/data/local/tmp/rufin.toml")
        adb("shell", "chmod", "644", "/data/local/tmp/rufin.toml")
        adb("shell", "run-as", PACKAGE, "cp", "/data/local/tmp/rufin.toml", "files/config/rufin.toml")
        adb("shell", "rm", "/data/local/tmp/rufin.toml")
    open_app()
    for _ in range(60):
        token = re.search(r'"(?:scope:[^"]*:)?web-controller:token":\s*"([^"]+)"', app_file("config/secrets.json"))
        if token:
            break
        time.sleep(0.5)
    else:
        sys.exit("Rufin wrote no controller token; see emu.py log")
    port = adb("forward", "tcp:0", f"tcp:{settings['web_controller']['port']}").strip()
    # The token is written before the controller listens.
    for _ in range(60):
        try:
            connection = http.client.HTTPConnection("127.0.0.1", int(port), timeout=5)
            connection.request("GET", "/api")
            connection.getresponse().read()
            break
        except (OSError, http.client.HTTPException):
            time.sleep(0.5)
    else:
        sys.exit("Rufin's controller does not answer; see emu.py log")
    subprocess.run([sys.executable, str(ROOT / "scripts/check.py"), "--run", "emulator", "attach", port,
                    base64.b64decode(token[1]).decode()], check=True)


def shot(file, crop):
    """Waits for two equal frames, so nobody has to guess a sleep; gives up on a moving screen."""
    end, last = time.time() + 4, None
    # An Automotive image has a second display (the cluster); screencap wants the main one named.
    main_display = re.search(r"Display (\d+) \(HWC display 0\)", adb("shell", "dumpsys", "SurfaceFlinger", "--display-id"))[1]
    while True:
        frame = adb("exec-out", "screencap", "-d", main_display, "-p", binary=True)
        if frame == last or time.time() > end:
            break
        last = frame
        time.sleep(0.3)
    pathlib.Path(file).write_bytes(frame)
    if crop:
        from PIL import Image
        x, y, width, height = (int(part) for part in crop.replace("x", ",").split(","))
        Image.open(file).crop((x, y, x + width, y + height)).save(file)
    print(pathlib.Path(file).resolve())


def elements():
    """(class, text, x, y, flags) of everything on screen that has text or takes input."""
    for _ in range(4):
        dump = adb("exec-out", "uiautomator", "dump", "/dev/tty", check=False)
        if "<hierarchy" in dump:
            break
        time.sleep(0.7)
    else:
        sys.exit("the screen never went idle for a dump (an animation is running); use emu.py shot")
    found = []

    def label(node):
        return node.get("text") or node.get("content-desc") or ""

    def walk(node, named):
        text = label(node)
        flags = [flag for flag in ("clickable", "long-clickable", "checkable", "checked", "selected", "scrollable",
                                   "focused") if node.get(flag) == "true"]
        if node.get("enabled") == "false":
            flags.append("disabled")
        if not text and "clickable" in flags:
            # A Compose button is an unnamed box around its text or icon: it takes that name.
            text = next((label(child) for child in node.iter("node") if label(child)), "")
            named = text
        elif text and text == named:
            return
        left, top, right, bottom = map(int, re.findall(r"-?\d+", node.get("bounds")))
        if (text or flags) and right > left and bottom > top:
            found.append((node.get("class").rsplit(".", 1)[-1], text, (left + right) // 2, (top + bottom) // 2,
                          " ".join(flags)))
        for child in node:
            walk(child, named)

    for top in ElementTree.fromstring(dump[dump.index("<hierarchy"):dump.rindex(">") + 1]):
        walk(top, None)
    return found


def find(text):
    named = [element for element in elements() if element[1]]
    matches = ([element for element in named if element[1].lower() == text.lower()]
               or [element for element in named if text.lower() in element[1].lower()])
    # A label and the clickable row around it share a centre often enough; one tap serves both.
    points = sorted({(x, y) for _, _, x, y, _ in matches})
    if len(points) != 1:
        listing = "\n".join(f"  {kind} {name!r} {x},{y} {flags}" for kind, name, x, y, flags in matches)
        sys.exit(f"{len(points)} places match {text!r}; tap one by its x y:\n{listing}" if matches
                 else f"nothing on screen matches {text!r}; emu.py tree lists what is there")
    return points[0]


def main():
    if sys.argv[1:2] == ["_watch"]:
        return watch()
    if sys.argv[1:2] == ["adb"]:
        start()
        return subprocess.run([str(SDK / "platform-tools/adb"), "-s", SERIAL, *sys.argv[2:]]).returncode
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("start", "install", "open", "controller", "adb"):
        commands.add_parser(name)
    capture = commands.add_parser("shot")
    capture.add_argument("file")
    capture.add_argument("--crop", help="X,Y,WxH: save only that rectangle")
    commands.add_parser("tree").add_argument("text", nargs="?", default="")
    tap = commands.add_parser("tap")
    tap.add_argument("target", nargs="+")
    tap.add_argument("--long", action="store_true")
    swipe = commands.add_parser("swipe")
    swipe.add_argument("path", type=int, nargs=4)
    swipe.add_argument("ms", type=int, nargs="?", default=300)
    commands.add_parser("type").add_argument("text")
    commands.add_parser("key").add_argument("keys", nargs="+")
    commands.add_parser("log").add_argument("lines", type=int, nargs="?", default=60)
    args = parser.parse_args()
    start()
    if args.command == "start":
        print(f"running as {SERIAL}")
    elif args.command == "install":
        install()
    elif args.command == "open":
        open_app()
    elif args.command == "controller":
        controller()
    elif args.command == "shot":
        shot(args.file, args.crop)
    elif args.command == "tree":
        for kind, name, x, y, flags in elements():
            if args.text.lower() in name.lower():
                print(f"{kind} {name!r} {x},{y} {flags}".rstrip())
    elif args.command == "tap":
        numbers = [part for part in args.target if re.fullmatch(r"\d+(\.\d+)?", part)]
        x, y = map(float, numbers) if len(numbers) == len(args.target) == 2 else find(" ".join(args.target))
        point = [str(int(x)), str(int(y))]
        adb("shell", "input", *(["swipe", *point, *point, "700"] if args.long else ["tap", *point]))
        print(f"tapped {point[0]},{point[1]}")
    elif args.command == "swipe":
        adb("shell", "input", "swipe", *map(str, args.path), str(args.ms))
    elif args.command == "type":
        adb("shell", "input", "text", shlex.quote(args.text.replace(" ", "%s")))
    elif args.command == "key":
        for key in args.keys:
            adb("shell", "input", "keyevent", key if key.startswith("KEYCODE_") else f"KEYCODE_{key.upper()}")
    elif args.command == "log":
        pid = adb("shell", "pidof", PACKAGE, check=False).strip()
        print(adb("logcat", "-d", "-t", str(args.lines), *(["--pid", pid] if pid else ["-b", "crash"])).rstrip())


if __name__ == "__main__":
    sys.exit(main())
