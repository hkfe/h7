"""`devbox`: run builds and tests on the H7 devbox (an Azure VM reached over
Tailscale) instead of this machine.

    python -m devbox up | status | down
    python -m devbox run [--fallback-local] [--backend cargo|justrust]
                         [--timeout SECS] -- <command...>
    python -m devbox logs <job_id>
    python -m devbox ci [--all] [--job NAME ...] [--base REF] [--plan]
    python -m devbox setup [--install-shim] | doctor

Run from `tools/`, or from anywhere with `tools/` on PYTHONPATH. Standard
library only. New here? `python tools/devbox setup`, and see infra/devbox/ONBOARDING.md.
"""

# Exit code for devbox's own errors, as `devbox-job` uses on the box.
DEVBOX_ERROR = 125


class DevboxError(Exception):
    """A problem devbox can explain: bad config, Azure, the box, git."""
