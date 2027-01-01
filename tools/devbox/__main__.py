"""Forwards `python tools/devbox` to the devbox CLI, now infra/devboxes/cli,
for shims installed before 0.6.1. Deleted in 0.6.2."""
import runpy, sys, pathlib
sys.exit(runpy.run_path(str(pathlib.Path(__file__).resolve().parents[2] / "infra" / "devboxes" / "cli"), run_name="__main__"))
