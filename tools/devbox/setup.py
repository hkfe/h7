"""`devbox setup` and `devbox doctor`: take a new contributor from a fresh
clone to a working `devbox run`, and say exactly what is missing.

`doctor` only looks. `setup` also writes the config file when it is
missing, optionally installs a `devbox` command (`--install-shim`), starts
the box, accepts its Tailscale SSH host key once and runs a tiny job. Both
are safe to rerun.

The sops check only reads sops' exit code: the decrypted values go to the
null device and are never shown or kept."""

import json
import os
import re
import subprocess
from pathlib import Path

from . import DEVBOX_ERROR, DevboxError, config, remote, ship

MIN_PYTHON = (3, 9)
MIN_SOPS = (3, 13)
TAILNET = "hkfe.github"
CHECK_FAILED = 1
TEST_COMMAND = ["cargo", "--version"]
DOCS = "infra/devbox/ONBOARDING.md"


def run_tool(argv, keep_stdout=True, timeout=60):
    """Runs a local tool without a console window. Returns (code, stdout,
    stderr) as text, or None when the tool is not installed. With
    `keep_stdout` off, stdout goes to the null device."""
    try:
        result = subprocess.run(
            argv,
            stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE if keep_stdout else subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            timeout=timeout,
            creationflags=remote.NO_WINDOW,
        )
    except FileNotFoundError:
        return None
    except subprocess.TimeoutExpired:
        return (-1, "", "timed out after %d seconds" % timeout)
    except OSError as error:
        return (-1, "", str(error))

    def text(raw):
        return (raw or b"").decode("utf-8", "replace")

    return result.returncode, text(result.stdout), text(result.stderr)


# The fix for each missing tool, per platform: win32, darwin, linux.
INSTALL = {
    "python": {
        "win32": "winget install Python.Python.3.12",
        "darwin": "brew install python",
        "linux": "install python3 (3.9 or newer) with your package manager",
    },
    "git": {
        "win32": "winget install Git.Git",
        "darwin": "xcode-select --install   (or: brew install git)",
        "linux": "sudo apt install git   (or your package manager)",
    },
    "ssh": {
        "win32": "Settings > System > Optional features > add 'OpenSSH Client'",
        "darwin": "macOS ships ssh; check that /usr/bin is on PATH",
        "linux": "sudo apt install openssh-client   (or your package manager)",
    },
    "sops": {
        "win32": "winget install SecretsOPerationS.SOPS   (to update: winget upgrade SecretsOPerationS.SOPS)",
        "darwin": "brew install sops   (to update: brew upgrade sops)",
        "linux": "download sops 3.13 or newer from https://github.com/getsops/sops/releases",
    },
    "tailscale": {
        "win32": "winget install Tailscale.Tailscale, then sign in from the tray icon",
        "darwin": "brew install --cask tailscale (or the App Store), then sign in",
        "linux": "curl -fsSL https://tailscale.com/install.sh | sh, then sudo tailscale up",
    },
}


def platform_key(platform):
    if platform.startswith("win"):
        return "win32"
    if platform == "darwin":
        return "darwin"
    return "linux"


class Check:
    def __init__(self, name, ok, detail, fix=None, skipped=False):
        self.name = name
        self.ok = ok
        self.detail = detail
        self.fix = fix
        self.skipped = skipped


def version_tuple(text):
    found = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", text)
    if not found:
        return None
    return tuple(int(part or 0) for part in found.groups())


class Doctor:
    def __init__(self, deps):
        self.deps = deps
        self.tool = deps.tool
        self.platform = platform_key(deps.platform)
        self.env = deps.env
        self.home = Path(deps.home)

    def fix(self, tool):
        return INSTALL[tool][self.platform]

    # --- the checks ---------------------------------------------------

    def python(self):
        info = self.deps.python_version
        shown = "%d.%d.%d" % tuple(info[:3])
        if tuple(info[:2]) < MIN_PYTHON:
            return Check("python", False, "python %s is too old (3.9 or newer)" % shown, self.fix("python"))
        return Check("python", True, "python %s" % shown)

    def git(self):
        found = self.tool(["git", "--version"])
        if found is None or found[0] != 0:
            return Check("git", False, "git is not installed or not on PATH", self.fix("git"))
        return Check("git", True, found[1].strip())

    def ssh(self):
        found = self.tool(["ssh", "-V"])
        if found is None:
            return Check("ssh", False, "ssh is not installed or not on PATH", self.fix("ssh"))
        # ssh -V prints its version on stderr.
        line = (found[2].strip() or found[1].strip()).splitlines()
        return Check("ssh", True, line[0] if line else "ssh")

    def sops(self):
        found = self.tool(["sops", "--version", "--disable-version-check"])
        if found is not None and found[0] != 0:
            # Older sops releases do not know --disable-version-check.
            found = self.tool(["sops", "--version"])
        if found is None:
            return Check("sops", False, "sops is not installed or not on PATH (open a new terminal after "
                         "installing it)", self.fix("sops"))
        version = version_tuple(found[1] + found[2])
        if version is None:
            return Check("sops", False, "cannot read the version sops printed", self.fix("sops"))
        shown = ".".join(str(part) for part in version)
        if version[:2] < MIN_SOPS:
            return Check("sops", False, "sops %s is too old: 3.13 or newer reads the post-quantum age keys"
                         % shown, self.fix("sops"))
        return Check("sops", True, "sops %s" % shown)

    def tailscale_binary(self):
        candidates = ["tailscale"]
        if self.platform == "win32":
            for var in ("ProgramFiles", "ProgramW6432"):
                if self.env.get(var):
                    candidates.append(str(Path(self.env[var]) / "Tailscale" / "tailscale.exe"))
        elif self.platform == "darwin":
            candidates.append("/Applications/Tailscale.app/Contents/MacOS/Tailscale")
        for candidate in candidates:
            if candidate == "tailscale" or Path(candidate).is_file():
                found = self.tool([candidate, "status", "--json"])
                if found is not None:
                    return candidate, found
        return None, None

    def tailscale(self, host):
        """Two checks: logged in to the tailnet, and the box visible in it."""
        binary, found = self.tailscale_binary()
        if binary is None:
            return [Check("tailscale", False, "tailscale is not installed or not on PATH", self.fix("tailscale"))]
        code, stdout, stderr = found
        try:
            status = json.loads(stdout) if stdout.strip() else {}
        except ValueError:
            status = {}
        state = status.get("BackendState") if isinstance(status, dict) else None
        if code != 0 or state != "Running":
            detail = "Tailscale is %s" % ("not logged in" if state in (None, "NeedsLogin", "NoState")
                                          else state.lower() if state else "not running")
            return [Check("tailscale", False, detail,
                          "open Tailscale and sign in with the login you sent the owner (tailnet %s)" % TAILNET)]
        tailnet = (status.get("CurrentTailnet") or {}).get("Name")
        if tailnet and tailnet != TAILNET:
            return [Check("tailscale", False, "Tailscale is on the tailnet %s, not %s" % (tailnet, TAILNET),
                          "switch to it: tailscale switch %s (or pick it in the Tailscale menu)" % TAILNET)]
        checks = [Check("tailscale", True, "Tailscale is logged in to %s" % (tailnet or "a tailnet"))]
        peer = find_peer(status, host)
        if peer is None:
            checks.append(Check(
                "devbox in tailnet", False,
                "%s is not visible in `tailscale status`: the tailnet policy does not let your login reach it yet"
                % host,
                "send the owner your Tailscale login (%s, Get access); once the owner's deploy has run, "
                "run devbox doctor again" % DOCS))
        else:
            online = "online" if peer.get("Online") else "offline, which is normal while the VM is off"
            checks.append(Check("devbox in tailnet", True, "%s is visible (%s)" % (host, online)))
        return checks

    def age_key_path(self):
        """Where sops looks for the age key on this OS, or None when the key
        is in SOPS_AGE_KEY itself."""
        if self.env.get("SOPS_AGE_KEY"):
            return None
        if self.env.get("SOPS_AGE_KEY_FILE"):
            return Path(self.env["SOPS_AGE_KEY_FILE"])
        return default_age_key_path(self.platform, self.env, self.home)

    def age_key(self):
        path = self.age_key_path()
        if path is None:
            return Check("age key", True, "SOPS_AGE_KEY is set")
        try:
            size = path.stat().st_size if path.is_file() else -1
        except OSError:
            size = -1
        if size > 0:
            return Check("age key", True, "age key file %s" % path)
        hint = ""
        stray = self.home / ".config" / "sops" / "age" / "keys.txt"
        if self.platform == "darwin" and stray.is_file() and stray != path:
            hint = " (found %s, but sops on macOS does not look there)" % stray
        return Check("age key", False, "no age key at %s%s" % (path, hint),
                     "make one (%s, Get access) or move yours there; or set SOPS_AGE_KEY_FILE to its path" % DOCS)

    def decrypt(self):
        secrets = Path(self.deps.repo_root).joinpath(*config.SECRETS_FILE)
        if not secrets.is_file():
            return Check("client secrets", False, "%s is missing" % secrets,
                         "run this from an up-to-date checkout of hkfe/h7 on staging (git pull)")
        found = self.tool(["sops", "-d", str(secrets)], keep_stdout=False)
        if found is None:
            return Check("client secrets", False, "sops is not installed", self.fix("sops"))
        code, _, stderr = found
        if code == 0:
            return Check("client secrets", True, "sops can decrypt %s" % "/".join(config.SECRETS_FILE))
        text = stderr.lower()
        if "no identity matched" in text or "failed to get the data key" in text or "0 successful groups" in text:
            return Check("client secrets", False,
                         "client.yaml is not encrypted to your age key (or your key file holds another key)",
                         "send the owner your age PUBLIC key (%s, Get access); after the owner's PR is merged, "
                         "git pull and run devbox doctor again" % DOCS)
        first = next((line.strip() for line in stderr.splitlines() if line.strip()), "no message")
        return Check("client secrets", False, "sops -d failed (exit %d): %s" % (code, first[:200]),
                     "check your age key file and sops version, then run devbox doctor again")

    def config_file(self):
        path = config.config_path(self.deps)
        missing = []
        values = read_config(path) if path.is_file() else {}
        if values is None:
            return Check("config", False, "%s is not valid JSON" % path, "run devbox setup --force to rewrite it")
        for key in config.KEYS:
            if not values.get(key) and not self.env.get(config.env_name(key)):
                missing.append(key)
        if missing:
            return Check("config", False, "%s lacks %s" % (path, ", ".join(missing)),
                         "run devbox setup (it writes the defaults)")
        return Check("config", True, "config %s" % path)

    def host_key(self, host):
        found = self.tool(["ssh-keygen", "-F", host])
        if found is None:
            return Check("host key", True, "cannot check known_hosts (no ssh-keygen); skipped", skipped=True)
        if found[0] == 0 and found[1].strip():
            return Check("host key", True, "%s is in known_hosts" % host)
        return Check("host key", False, "%s is not in known_hosts yet" % host,
                     "run devbox setup (it accepts the box's Tailscale SSH key once)")

    def run(self, host, with_config=True):
        checks = [self.python(), self.git(), self.ssh(), self.sops()]
        checks += self.tailscale(host)
        checks.append(self.age_key())
        sops_ok = checks[3].ok
        if sops_ok and checks[-1].ok:
            checks.append(self.decrypt())
        else:
            checks.append(Check("client secrets", False,
                                "client.yaml not checked: needs sops and the age key first", skipped=True))
        if with_config:
            checks.append(self.config_file())
        return checks


def default_age_key_path(platform, env, home):
    """sops' own default: %AppData% on Windows, $XDG_CONFIG_HOME or
    ~/Library/Application Support on macOS, $XDG_CONFIG_HOME or ~/.config
    elsewhere."""
    tail = Path("sops") / "age" / "keys.txt"
    if platform == "win32":
        base = env.get("APPDATA") or str(home / "AppData" / "Roaming")
        return Path(base) / tail
    if env.get("XDG_CONFIG_HOME"):
        return Path(env["XDG_CONFIG_HOME"]) / tail
    if platform == "darwin":
        return home / "Library" / "Application Support" / tail
    return home / ".config" / tail


def find_peer(status, host):
    want = host.split("@")[-1].split(".")[0].lower()
    peers = status.get("Peer") or {}
    for peer in peers.values() if isinstance(peers, dict) else []:
        names = [str(peer.get("HostName") or ""), str(peer.get("DNSName") or "").split(".")[0]]
        if want in (name.lower() for name in names if name):
            return peer
    return None


def read_config(path):
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    return data if isinstance(data, dict) else None


def write_config(deps, force):
    """Writes the defaults into the config file: missing keys are added,
    different values are kept unless `force`. Returns a Check."""
    path = config.config_path(deps)
    values = {}
    if path.is_file():
        values = read_config(path)
        if values is None:
            if not force:
                return Check("config", False, "%s is not valid JSON; left as it is" % path,
                             "fix it, or run devbox setup --force to rewrite it")
            values = {}
    changed = []
    differing = []
    for key, default in config.DEFAULTS.items():
        current = values.get(key)
        if not current:
            values[key] = default
            changed.append(key)
        elif current != default:
            if force:
                values[key] = default
                changed.append(key)
            else:
                differing.append(key)
    if changed:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(values, indent=2) + "\n", encoding="utf-8")
    if differing:
        return Check("config", True, "%s keeps your own %s (devbox setup --force resets them to the defaults)"
                     % (path, ", ".join(differing)))
    if changed:
        return Check("config", True, "wrote %s" % path)
    return Check("config", True, "config %s" % path)


def default_shim_dir(platform, env, home):
    if platform == "win32":
        base = env.get("LOCALAPPDATA") or str(home / "AppData" / "Local")
        return Path(base) / "Microsoft" / "WindowsApps"
    return home / ".local" / "bin"


def shim_text(platform, python, tools_dir):
    package = Path(tools_dir) / "devbox"
    if platform == "win32":
        return '@echo off\r\n"%s" "%s" %%*\r\n' % (python, package)
    return '#!/bin/sh\nexec "%s" "%s" "$@"\n' % (python, package)


def install_shim(deps, shim_dir, force):
    """Writes `devbox.cmd` (Windows) or `devbox` (elsewhere) into
    `shim_dir`, pointing at this checkout's tools folder. Returns a Check."""
    platform = platform_key(deps.platform)
    shim_dir = Path(shim_dir)
    path = shim_dir / ("devbox.cmd" if platform == "win32" else "devbox")
    tools_dir = Path(deps.repo_root) / "tools"
    text = shim_text(platform, deps.python, tools_dir)
    if path.is_file():
        try:
            with open(str(path), encoding="utf-8", newline="") as handle:
                current = handle.read()
        except OSError:
            current = None
        if current == text:
            return Check("devbox command", True, "%s is installed" % path)
        if not force:
            return Check("devbox command", False, "%s exists and points somewhere else; left as it is" % path,
                         "devbox setup --install-shim --force replaces it")
    shim_dir.mkdir(parents=True, exist_ok=True)
    with open(str(path), "w", encoding="utf-8", newline="") as handle:
        handle.write(text)
    if platform != "win32":
        os.chmod(str(path), 0o755)
    on_path = [os.path.normcase(os.path.abspath(p)) for p in deps.env.get("PATH", "").split(os.pathsep) if p]
    if os.path.normcase(os.path.abspath(str(shim_dir))) not in on_path:
        if platform == "win32":
            how = "add it in Settings > System > About > Advanced system settings > Environment Variables"
        else:
            how = "add export PATH=\"%s:$PATH\" to ~/.zshrc or ~/.bashrc" % shim_dir
        return Check("devbox command", True, "wrote %s, but %s is not on PATH: %s, then open a new terminal"
                     % (path, shim_dir, how))
    return Check("devbox command", True, "wrote %s (open a new terminal to use `devbox`)" % path)


def print_checks(deps, title, checks):
    width = 6
    deps.err.write("%s\n" % title)
    for check in checks:
        mark = "skip" if check.skipped else ("ok" if check.ok else "FAIL")
        deps.err.write("  [%s]%s %s\n" % (mark, " " * (width - len(mark) - 2), check.detail))
        if not check.ok and check.fix:
            deps.err.write("         fix: %s\n" % check.fix)
    deps.err.flush()


def failures(checks):
    return [check for check in checks if not check.ok and not check.skipped]


def host_of(deps):
    try:
        return config.load(deps).get("tailscale_host")
    except DevboxError:
        return config.DEFAULTS["tailscale_host"]


def cmd_doctor(args, deps):
    host = host_of(deps)
    doctor = Doctor(deps)
    checks = doctor.run(host)
    if not failures(checks):
        checks.append(doctor.host_key(host))
    print_checks(deps, "devbox doctor", checks)
    failed = failures(checks)
    if failed:
        deps.err.write("devbox: %d check%s failed. Fix %s, then run devbox doctor again. Help: %s\n"
                       % (len(failed), "" if len(failed) == 1 else "s", "it" if len(failed) == 1 else "them", DOCS))
        return CHECK_FAILED
    deps.err.write("devbox: all checks passed. Next: devbox run -- cargo check -p h7-core\n")
    return 0


def say(deps, message):
    deps.err.write("devbox: %s\n" % message)
    deps.err.flush()


def cmd_setup(args, deps, bring_up):
    """`bring_up(cfg, deps, accept_new)` comes from __main__."""
    first = [write_config(deps, args.force)]
    if args.install_shim or args.shim_dir:
        shim_dir = args.shim_dir or default_shim_dir(platform_key(deps.platform), deps.env, Path(deps.home))
        first.append(install_shim(deps, shim_dir, args.force))
    host = host_of(deps)
    checks = first + Doctor(deps).run(host, with_config=False)
    print_checks(deps, "devbox setup", checks)
    failed = failures(checks)
    if failed:
        deps.err.write("devbox: %d check%s failed. Fix %s, then run devbox setup again (it is safe to rerun). "
                       "Help: %s\n" % (len(failed), "" if len(failed) == 1 else "s",
                                       "it" if len(failed) == 1 else "them", DOCS))
        return CHECK_FAILED
    if args.no_box:
        deps.err.write("devbox: checks passed; skipped the box (--no-box)\n")
        return 0
    say(deps, "starting the box if it is off (a cold start takes about 2 minutes)")
    cfg = config.load(deps)
    try:
        box = bring_up(cfg, deps, accept_new=True)
    except DevboxError as error:
        say(deps, str(error))
        return DEVBOX_ERROR
    say(deps, "host key of builder@%s is in known_hosts" % host)
    say(deps, "running a test job: %s" % " ".join(TEST_COMMAND))
    try:
        shipment = ship.prepare(deps.repo_root)
        # The test job only needs a checkout: leave uncommitted changes
        # home, so a big edit in progress cannot fail setup.
        shipment.patch = b""
        code = box.run_job(shipment, TEST_COMMAND)
    except DevboxError as error:
        say(deps, str(error))
        return DEVBOX_ERROR
    if code != 0:
        say(deps, "the test job failed (exit %d); see its output above" % code)
        return code
    say(deps, "setup done. Try: devbox run -- cargo check -p h7-core")
    return 0


def add_parsers(sub, cmd_setup, cmd_doctor):
    setup = sub.add_parser("setup", help="set up this machine for the devbox (safe to rerun)")
    setup.add_argument("--install-shim", action="store_true",
                       help="install a `devbox` command that runs this checkout's devbox")
    setup.add_argument("--shim-dir", help="where to put the `devbox` command (default: %%LOCALAPPDATA%%\\"
                                          "Microsoft\\WindowsApps on Windows, ~/.local/bin elsewhere)")
    setup.add_argument("--force", action="store_true",
                       help="replace config values and a `devbox` command that differ")
    setup.add_argument("--no-box", action="store_true", help="only check this machine; do not start the box")
    setup.set_defaults(func=cmd_setup)
    doctor = sub.add_parser("doctor", help="check this machine's devbox setup without changing anything")
    doctor.set_defaults(func=cmd_doctor)

