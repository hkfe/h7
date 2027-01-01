"""`devbox`: run builds and tests on the H7 devbox (an Azure VM reached over
Tailscale) instead of this machine.

    devbox up [--hold DURATION|forever] | status | down
    devbox hold DURATION|forever | release
    devbox run [--fallback-local] [--backend cargo|justrust]
               [--timeout SECS] -- <command...>
    devbox logs <job_id>
    devbox ci [--all] [--job NAME ...] [--base REF] [--plan]
    devbox setup [--install-shim] | doctor

`devbox` is the shim `setup --install-shim` installs, or
`python infra/devboxes/cli` (`python tools/devbox` forwards here until
0.6.2). Standard library only. New here? `python infra/devboxes/cli setup`,
and see infra/devboxes/ONBOARDING.md.
"""

# Exit code for devbox's own errors, as `devbox-job` uses on the box.
DEVBOX_ERROR = 125


class DevboxError(Exception):
    """A problem devbox can explain: bad config, Azure, the box, git."""
