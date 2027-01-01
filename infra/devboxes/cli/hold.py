"""The hold: keeps the box up past its idle stop and its uptime cap until a
time, or until someone releases it.

It lives in the VM's Azure tag `devbox-hold-until`, as epoch seconds or
`forever`. The CLI writes it through the Azure API as the start/stop
service principal; the box's idle check reads it as root with the box's
managed identity (shared/nixos/modules/idle-stop.nix), so agent code on
the box cannot set or clear it. The rules here match
shared/nixos/modules/devbox-hold-state.sh: anything that is not
`forever` or 1 to 12 digits counts as no hold.
"""

import re
import time

from . import DevboxError

TAG = "devbox-hold-until"
FOREVER = "forever"
# Longer than this is a typo; `forever` is there for "until I say stop".
MAX_SECONDS = 366 * 24 * 3600
UNITS = {"s": 1, "m": 60, "h": 3600, "d": 86400}
_PART = re.compile(r"(\d+)([smhd])")
_VALUE = re.compile(r"[0-9]{1,12}")


def parse_duration(text):
    """`forever` gives None; `90m`, `2h`, `1h30m`, `3d` give seconds.
    Raises DevboxError on anything else."""
    text = (text or "").strip().lower()
    if text == FOREVER:
        return None
    parts = _PART.findall(text)
    if not text or "".join(n + u for n, u in parts) != text:
        raise DevboxError(
            "cannot read the hold %r: give a duration such as 30m, 2h, 1h30m or 3d, or `forever`" % text)
    seconds = sum(int(n) * UNITS[u] for n, u in parts)
    if seconds <= 0:
        raise DevboxError("a hold must be longer than zero; `devbox release` clears one")
    if seconds > MAX_SECONDS:
        raise DevboxError("a dated hold can be at most 366 days; use `forever` for longer")
    return seconds


def tag_value(seconds, now):
    """The tag for a hold of `seconds` (None: forever) starting at `now`."""
    return FOREVER if seconds is None else str(int(now) + seconds)


def read(value, now):
    """What a tag value means at `now`: ("none", None), ("forever", None),
    ("until", epoch), ("expired", epoch) or ("malformed", value)."""
    if value is None:
        return ("none", None)
    value = value.strip()
    if value == "":
        return ("none", None)
    if value == FOREVER:
        return ("forever", None)
    if not _VALUE.fullmatch(value):
        return ("malformed", value)
    until = int(value)
    return ("until", until) if until > now else ("expired", until)


def active(state):
    return state[0] in ("forever", "until")


def format_left(seconds):
    seconds = max(int(seconds), 0)
    days, rest = divmod(seconds, 86400)
    hours, rest = divmod(rest, 3600)
    minutes = rest // 60
    if days:
        return "%dd %dh" % (days, hours)
    if hours:
        return "%dh %dm" % (hours, minutes)
    return "%dm" % max(minutes, 1 if seconds else 0)


def format_time(epoch):
    return time.strftime("%Y-%m-%d %H:%M %Z", time.localtime(epoch))


def describe(state, now):
    kind, detail = state
    if kind == "forever":
        return "held up until you release it (devbox release or devbox down); it bills while up"
    if kind == "until":
        return "held up until %s (%s left); it bills while up" % (format_time(detail), format_left(detail - now))
    if kind == "expired":
        return "none (the last hold ended at %s); the box stops after 5 minutes idle" % format_time(detail)
    if kind == "malformed":
        return "none (the tag %s holds %r, which is not a hold)" % (TAG, detail[:40])
    return "none; the box stops after 5 minutes idle"
