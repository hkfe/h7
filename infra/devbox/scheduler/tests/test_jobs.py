"""Job building blocks: the backend swap, the environment, the setup
steps, request checks, the real process runner and healing a broken git
dir with real git."""

import asyncio
import base64
import os
import shutil
import subprocess
import time
import unittest

from _support import POSIX, AsyncTempBox, TempBox, config

from devbox_scheduler import jobs
from devbox_scheduler.jobs import JobRequest, ProcessRunner


class BackendTest(unittest.TestCase):
    def test_justrust_swaps_cargo(self):
        self.assertEqual(
            jobs.backend_command(["cargo", "test", "-p", "h7-server"], "justrust"),
            ["justrust", "test", "-p", "h7-server"],
        )

    def test_cargo_keeps_the_command(self):
        self.assertEqual(jobs.backend_command(["cargo", "check"], "cargo"), ["cargo", "check"])

    def test_other_commands_are_untouched(self):
        self.assertEqual(jobs.backend_command(["bun", "test"], "justrust"), ["bun", "test"])


class EnvTest(TempBox):
    def test_the_build_env_points_at_the_slot_and_sccache(self):
        env = jobs.job_env({"PATH": "/bin", "CARGO_TARGET_DIR": "/elsewhere"}, self.paths, 2, config())
        self.assertEqual(env["PATH"], "/bin")
        self.assertEqual(env["CARGO_TARGET_DIR"], str(self.paths.slot_target(2)))
        self.assertEqual(env["RUSTC_WRAPPER"], "sccache")
        self.assertEqual(env["SCCACHE_DIR"], str(self.paths.sccache))
        self.assertEqual(env["SCCACHE_CACHE_SIZE"], "100G")
        self.assertEqual(env["CARGO_BUILD_JOBS"], "6")


class StepsTest(TempBox):
    def test_mirror_is_cloned_once_then_fetched(self):
        steps = jobs.mirror_steps(self.paths)
        self.assertEqual(steps[0][:3], ["git", "clone", "--mirror"])
        self.paths.mirror.mkdir()
        steps = jobs.mirror_steps(self.paths)
        self.assertEqual(steps, [["git", "-C", str(self.paths.mirror), "fetch", "--quiet", "--prune", "origin"]])

    def test_slot_steps_check_out_the_base_then_bundle_and_patch(self):
        job_dir = self.paths.job_dir("j1")
        steps = jobs.slot_steps(self.paths, 1, job_dir, "origin/master", bundle=True, patch=True)
        src = str(self.paths.slot_src(1))
        verbs = [s[3] if s[1] == "-C" else s[1] for s in steps]
        self.assertEqual(verbs, ["clone", "fetch", "bundle", "checkout", "clean", "apply"])
        self.assertIn(str(job_dir / "bundle"), steps[2])
        self.assertEqual(steps[3][-1], "master")
        self.assertIn(str(job_dir / "patch"), steps[5])
        self.assertTrue(all(src in s for s in steps))

    def test_an_existing_checkout_is_not_cloned_again(self):
        (self.paths.slot_src(0) / ".git").mkdir(parents=True)
        steps = jobs.slot_steps(self.paths, 0, self.paths.job_dir("j"), "abc123", bundle=False, patch=False)
        verbs = [s[3] for s in steps]
        self.assertEqual(verbs, ["fetch", "checkout", "clean"])


class RequestTest(unittest.TestCase):
    def test_a_good_request(self):
        patch = base64.b64encode(b"diff").decode()
        req = JobRequest.from_dict(
            {"base": "abc", "argv": ["cargo", "test"], "backend": "justrust", "timeout": 10, "patch": patch}
        )
        self.assertEqual(req.argv, ["cargo", "test"])
        self.assertEqual(req.patch_bytes(), b"diff")
        self.assertEqual(jobs.base_rev(JobRequest(base="origin/main", argv=["x"]).base), "main")

    def test_bad_requests_are_refused(self):
        bad = [
            {"base": "abc", "argv": []},
            {"base": "", "argv": ["x"]},
            {"base": "--upload-pack=x", "argv": ["x"]},
            {"base": "origin/--orphan", "argv": ["x"]},
            {"base": "origin/-x", "argv": ["x"]},
            {"base": "origin/", "argv": ["x"]},
            {"base": "abc", "argv": ["x"], "backend": "make"},
            {"base": "abc", "argv": ["x"], "timeout": 0},
            {"base": "abc", "argv": ["x"], "patch": "not base64!"},
            {"base": "abc", "argv": "x"},
        ]
        for b in bad:
            with self.assertRaises(ValueError, msg=b):
                JobRequest.from_dict(b)

    def test_job_ids_are_safe_names(self):
        ids = {jobs.new_job_id(lambda: 0.0) for _ in range(20)}
        self.assertEqual(len(ids), 20)
        for i in ids:
            self.assertTrue(jobs.valid_job_id(i), i)
        self.assertFalse(jobs.valid_job_id("../etc"))
        self.assertFalse(jobs.valid_job_id(""))


@unittest.skipUnless(POSIX, "process groups are POSIX only")
class ProcessRunnerTest(AsyncTempBox):
    async def test_output_goes_to_the_log_and_the_code_comes_back(self):
        log = self.tmp / "log"
        code = await ProcessRunner().run(
            ["sh", "-c", "echo out; echo err >&2; exit 3"], cwd=str(self.tmp), env=dict(os.environ), log=log, timeout=10
        )
        self.assertEqual(code, 3)
        self.assertEqual(sorted(log.read_text().split()), ["err", "out"])

    async def test_timeout_kills_the_process_group_and_returns_124(self):
        log = self.tmp / "log"
        pidfile = self.tmp / "pid"
        script = f"sleep 30 & echo $! > {pidfile}; wait"
        start = time.monotonic()
        code = await ProcessRunner(kill_grace=0.5).run(
            ["sh", "-c", script], cwd=str(self.tmp), env=dict(os.environ), log=log, timeout=0.5
        )
        self.assertEqual(code, 124)
        self.assertLess(time.monotonic() - start, 10)
        child = int(pidfile.read_text())
        for _ in range(50):
            if not _alive(child):
                break
            await asyncio.sleep(0.1)
        self.assertFalse(_alive(child), "the background child survived")

    async def test_a_missing_program_is_a_devbox_error(self):
        code = await ProcessRunner().run(
            ["devbox-no-such-program"], cwd=str(self.tmp), env=dict(os.environ), log=self.tmp / "log", timeout=5
        )
        self.assertEqual(code, 125)


def _alive(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            state = f.read().rsplit(")", 1)[1].split()[0]
    except FileNotFoundError:
        return False
    return state != "Z"


def git(*args, cwd=None, check=True):
    env = dict(os.environ, GIT_CONFIG_NOSYSTEM="1", GIT_TERMINAL_PROMPT="0")
    ident = ["-c", "user.name=devbox", "-c", "user.email=devbox@example.invalid", "-c", "init.defaultBranch=main"]
    return subprocess.run(
        ["git", *ident, *args], cwd=cwd, env=env, capture_output=True, text=True, check=check
    )


class HealGitDirTest(TempBox):
    def test_old_locks_go_and_fresh_ones_stay(self):
        repo = self.tmp / "r.git"
        (repo / "refs" / "heads").mkdir(parents=True)
        (repo / "objects").mkdir()
        old = repo / "refs" / "heads" / "main.lock"
        fresh = repo / "packed-refs.lock"
        top_old = repo / "HEAD.lock"
        for p in (old, fresh, top_old):
            p.write_text("x")
        now = time.time()
        os.utime(old, (now - 600, now - 600))
        os.utime(top_old, (now - 600, now - 600))
        removed = jobs.heal_git_dir(repo, now)
        self.assertEqual(sorted(removed), sorted([old, top_old]))
        self.assertTrue(fresh.exists())

    def test_a_missing_dir_is_fine(self):
        self.assertEqual(jobs.heal_git_dir(self.tmp / "nope"), [])

    def test_corruption_markers(self):
        self.assertTrue(jobs.looks_corrupt("error: object file ./objects/1b/ab is empty"))
        self.assertTrue(jobs.looks_corrupt("error: refs/pull/895/merge: badRefContent"))
        self.assertTrue(jobs.looks_corrupt("fatal: bad object refs/pull/895/merge"))
        self.assertFalse(jobs.looks_corrupt("error: pathspec 'nope' did not match any file(s) known to git"))
        self.assertFalse(jobs.looks_corrupt("error: patch failed: a.rs:1"))


@unittest.skipUnless(shutil.which("git"), "git is not installed")
class HealRealGitTest(TempBox):
    """The crash the devbox hit: an empty loose object and an empty ref in
    the mirror fail every fetch until they are removed."""

    def setUp(self):
        super().setUp()
        self.origin = self.tmp / "origin"
        git("init", "-q", str(self.origin))
        self.commit("one")
        self.mirror = self.tmp / "mirror.git"
        git("clone", "--mirror", "-q", str(self.origin), str(self.mirror))

    def commit(self, text):
        (self.origin / "f").write_text(text)
        git("add", "f", cwd=self.origin)
        git("commit", "-q", "-m", text, cwd=self.origin)
        return git("rev-parse", "HEAD", cwd=self.origin).stdout.strip()

    def test_heal_fixes_an_empty_object_and_an_empty_ref(self):
        sha = self.commit("two")  # in origin only, so the fetch wants it
        empty_object = self.mirror / "objects" / sha[:2] / sha[2:]
        empty_object.parent.mkdir(parents=True, exist_ok=True)
        empty_object.write_bytes(b"")
        empty_ref = self.mirror / "refs" / "pull" / "895" / "merge"
        empty_ref.parent.mkdir(parents=True)
        empty_ref.write_bytes(b"")
        broken = git("-C", str(self.mirror), "fetch", "--quiet", "--prune", "origin", check=False)
        self.assertNotEqual(broken.returncode, 0)
        self.assertTrue(jobs.looks_corrupt(broken.stderr), broken.stderr)

        removed = jobs.heal_git_dir(self.mirror)

        self.assertIn(empty_object, removed)
        self.assertIn(empty_ref, removed)
        git("-C", str(self.mirror), "fetch", "--quiet", "--prune", "origin")
        self.assertEqual(git("-C", str(self.mirror), "rev-parse", "main").stdout.strip(), sha)
        git("-C", str(self.mirror), "fsck", "--no-dangling")

    def test_a_healthy_mirror_is_left_alone(self):
        self.assertEqual(jobs.heal_git_dir(self.mirror), [])
