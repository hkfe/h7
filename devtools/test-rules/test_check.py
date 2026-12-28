"""Tests of check.py: one passing and one failing snippet per rule, the lexer
cases a line scanner gets wrong, the allow comment, and the real repo.

    python -m unittest discover -s devtools/test-rules -p "test_*.py" -v
"""

from __future__ import annotations

import contextlib
import io
import os
import tempfile
import textwrap
import unittest
from pathlib import Path
from typing import Dict, List, Optional

import check

REPO = Path(__file__).resolve().parents[2]


class Tree:
    """A throwaway repo root with one crate, server/demo."""

    def __init__(self, files: Dict[str, str], enforced: Optional[str] = None):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        self.write("server/demo/Cargo.toml", '[package]\nname = "demo"\n')
        for rel, text in files.items():
            self.write(rel, textwrap.dedent(text))
        if enforced is not None:
            self.write(check.ENFORCED_FILE, enforced)

    def write(self, rel: str, text: str) -> None:
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def scan(self):
        return check.scan(self.root)

    def close(self) -> None:
        self._tmp.cleanup()


def scan_files(files: Dict[str, str]):
    tree = Tree(files)
    try:
        return tree.scan()
    finally:
        tree.close()


def rules(src: str, path: str = "server/demo/tests/t.rs") -> List[str]:
    hits, _, _ = scan_files({path: src})
    return [h.rule for h in hits]


class RuleCase(unittest.TestCase):
    def assertHits(self, src: str, expected: List[str], path: str = "server/demo/tests/t.rs") -> None:
        self.assertEqual(rules(src, path), expected)


class SleepRule(RuleCase):
    def test_a_std_sleep_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn waits() { std::thread::sleep(Duration::from_millis(5)); }
            """,
            ["sleep"],
        )

    def test_a_tokio_sleep_on_a_real_clock_is_a_hit(self):
        self.assertHits(
            """
            #[tokio::test]
            async fn waits() { tokio::time::sleep(Duration::from_millis(5)).await; }
            """,
            ["sleep"],
        )

    def test_start_paused_allows_a_tokio_sleep(self):
        self.assertHits(
            """
            use tokio::time::{sleep, Duration};
            #[tokio::test(start_paused = true)]
            async fn waits() { sleep(Duration::from_secs(60)).await; }
            """,
            [],
        )

    def test_a_helper_in_an_all_paused_file_may_sleep(self):
        self.assertHits(
            """
            async fn later() { tokio::time::sleep(Duration::from_secs(1)).await; }
            #[tokio::test(start_paused = true)]
            async fn one() { later().await; }
            #[tokio::test(start_paused = true)]
            async fn two() { later().await; }
            """,
            [],
        )

    def test_a_helper_in_a_file_with_a_real_clock_test_is_a_hit(self):
        self.assertHits(
            """
            async fn later() { tokio::time::sleep(Duration::from_secs(1)).await; }
            #[tokio::test(start_paused = true)]
            async fn one() { later().await; }
            #[tokio::test]
            async fn two() { later().await; }
            """,
            ["sleep"],
        )

    def test_a_method_named_sleep_is_not_a_hit(self):
        self.assertHits(
            """
            use tokio::time::sleep;
            fn sleep_ms() {}
            #[test]
            fn t() { clock.sleep(5); sleep_ms(); }
            """,
            [],
        )


class NetworkRule(RuleCase):
    def test_loopback_binds_are_fine(self):
        self.assertHits(
            """
            #[tokio::test(start_paused = true)]
            async fn t() {
                let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let s = TcpStream::connect(format!("127.0.0.1:{port}")).await;
                let (ws, _) = connect_async(format!("ws://{addr}/h7")).await.unwrap();
                let u = UdpSocket::bind("localhost:0");
                let addr: SocketAddr = "10.1.2.3:80".parse().unwrap();
            }
            """,
            [],
        )

    def test_a_wildcard_bind_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() { let l = std::net::TcpListener::bind("0.0.0.0:0").unwrap(); }
            """,
            ["network"],
        )

    def test_a_hostname_connect_is_a_hit(self):
        self.assertHits(
            """
            #[tokio::test(start_paused = true)]
            async fn t() { connect_async("wss://example.com/ws").await.unwrap(); }
            """,
            ["network"],
        )

    def test_an_ipv6_wildcard_endpoint_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() { quinn::Endpoint::client("[::]:0".parse().unwrap()).unwrap(); }
            """,
            ["network"],
        )

    def test_an_http_client_is_a_hit(self):
        self.assertHits(
            """
            #[tokio::test(start_paused = true)]
            async fn t() { let c = reqwest::Client::new(); }
            """,
            ["network"],
        )


class AgentCliRule(RuleCase):
    def test_a_harmless_command_is_fine(self):
        self.assertHits(
            """
            #[test]
            fn t() { let mut c = Command::new("true"); c.arg("claude"); }
            """,
            [],
        )

    def test_spawning_claude_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() { std::process::Command::new("claude").arg("-p").status().unwrap(); }
            """,
            ["agent-cli"],
        )

    def test_locating_codex_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() { let p = which::which("codex.exe").unwrap(); }
            """,
            ["agent-cli"],
        )


class SnapshotRule(RuleCase):
    def test_a_fixture_input_is_fine(self):
        self.assertHits(
            """
            #[test]
            fn t() {
                let input = std::fs::read("tests/fixtures/session.jsonl").unwrap();
                assert_eq!(parse(&input).len(), 3);
            }
            """,
            [],
        )

    def test_insta_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() { insta::assert_snapshot!(render()); }
            """,
            ["snapshot"],
        )

    def test_a_golden_path_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() { let want = std::fs::read_to_string("tests/golden/out.rs").unwrap(); }
            """,
            ["snapshot"],
        )

    def test_a_bless_switch_is_a_hit(self):
        self.assertHits(
            """
            fn bless() -> bool { std::env::var("H7_BLESS").is_ok() }
            """,
            ["snapshot"],
        )

    def test_an_update_switch_is_a_hit(self):
        self.assertHits(
            """
            fn update() -> bool { std::env::var_os("UPDATE_GOLDENS").is_some() }
            """,
            ["snapshot"],
        )

    def test_a_snapshot_dir_is_a_hit(self):
        hits, _, _ = scan_files({"server/demo/tests/snapshots/a.snap": "x\n"})
        self.assertEqual([(h.rule, h.file) for h in hits], [("snapshot", "server/demo/tests/snapshots")])


class CasesRule(RuleCase):
    def test_the_cases_helper_is_fine(self):
        self.assertHits(
            """
            proptest! {
                #![proptest_config(ProptestConfig::with_cases(cases(32)))]
                #[test]
                fn p(x in 0u8..) { prop_assert!(x >= 0); }
            }
            """,
            [],
        )

    def test_a_small_literal_count_is_fine(self):
        self.assertHits(
            """
            fn config() -> ProptestConfig { ProptestConfig { cases: 64, ..ProptestConfig::default() } }
            proptest! {
                #![proptest_config(config())]
                #[test]
                fn p(x in 0u8..) {}
            }
            """,
            [],
        )

    def test_a_missing_config_is_a_hit(self):
        self.assertHits(
            """
            proptest! {
                #[test]
                fn p(x in 0u8..) {}
            }
            """,
            ["cases"],
        )

    def test_a_large_literal_count_is_a_hit(self):
        self.assertHits(
            """
            proptest! {
                #![proptest_config(ProptestConfig::with_cases(512))]
                #[test]
                fn p(x in 0u8..) {}
            }
            """,
            ["cases"],
        )

    def test_the_shared_prop_config_helper_is_fine(self):
        for form in (
            "#![proptest_config(h7_test_support::prop::config(32))]",
            "#![proptest_config(prop::config(32))]",
        ):
            with self.subTest(form=form):
                self.assertHits(
                    """
                    proptest! {
                        %s
                        #[test]
                        fn p(x in 0u8..) {}
                    }
                    """
                    % form,
                    [],
                )
        self.assertHits(
            """
            #[test]
            fn p() { let mut r = TestRunner::new(h7_test_support::prop::config(32)); }
            """,
            [],
        )

    def test_a_large_count_through_the_helper_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn p() { let mut r = TestRunner::new(prop::config(5000)); }
            """,
            ["cases"],
        )

    def test_a_local_config_fn_with_an_argument_is_followed(self):
        src = """
            fn cfg(n: u32) -> ProptestConfig { ProptestConfig::with_cases(cases(n)) }
            proptest! {
                #![proptest_config(cfg(%s))]
                #[test]
                fn p(x in 0u8..) {}
            }
            """
        self.assertHits(src % "32", [])
        self.assertHits(src % "100_000", ["cases"])

    def test_large_or_unresolved_counts_are_hits(self):
        table = [
            ("ProptestConfig::with_cases(cases(100_000))", ["cases"]),
            ("ProptestConfig::with_cases(N)", ["cases"]),
            ("ProptestConfig { cases: N, ..ProptestConfig::default() }", ["cases"]),
            ("ProptestConfig::with_cases(cases(M))", []),
            ("ProptestConfig::with_cases(count())", ["cases"]),
        ]
        for config, want in table:
            with self.subTest(config=config):
                self.assertHits(
                    """
                    const N: u32 = 10_000;
                    const M: u32 = 32;
                    proptest! {
                        #![proptest_config(%s)]
                        #[test]
                        fn p(x in 0u8..) {}
                    }
                    """
                    % config,
                    want,
                )

    def test_a_default_test_runner_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn p() { let mut r = TestRunner::new(ProptestConfig::default()); }
            """,
            ["cases"],
        )


class IgnoreRule(RuleCase):
    def test_a_nightly_ignore_is_fine(self):
        self.assertHits(
            """
            #[test]
            #[ignore = "nightly"]
            fn heavy() {}
            """,
            [],
        )

    def test_a_bare_ignore_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            #[ignore]
            fn heavy() {}
            """,
            ["ignore-reason"],
        )

    def test_another_reason_is_a_hit(self):
        self.assertHits(
            """
            #[test]
            #[ignore = "slow, run by hand"]
            fn heavy() {}
            """,
            ["ignore-reason"],
        )


class TimeoutRule(RuleCase):
    def test_a_paused_timeout_is_fine(self):
        self.assertHits(
            """
            #[tokio::test(start_paused = true)]
            async fn t() { tokio::time::timeout(Duration::from_secs(5), f()).await.unwrap_err(); }
            """,
            [],
        )

    def test_a_real_clock_timeout_fails_in_an_enforced_crate(self):
        tree = Tree(
            {
                "server/demo/tests/t.rs": """
                #[tokio::test]
                async fn t() { tokio::time::timeout(Duration::from_secs(5), f()).await.unwrap(); }
                """
            },
            enforced="server/demo\n",
        )
        try:
            hits, _, _ = tree.scan()
            self.assertEqual([h.rule for h in hits], ["timeout"])
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(check.main([str(tree.root)]), 1)
        finally:
            tree.close()


class Lexer(RuleCase):
    def test_rule_words_in_strings_and_comments_are_not_hits(self):
        self.assertHits(
            '''
            #[test]
            fn t() {
                // std::thread::sleep(Duration::from_secs(1));
                /* insta::assert_snapshot!(x); /* nested */ reqwest::get(u) */
                let a = "std::thread::sleep(d); #[ignore]";
                let b = r#"Command::new("claude") "quoted" insta::"#;
                let c = '"';
                let d = '\\'';
                let e = b"reqwest::";
                assert_eq!(a.len() + b.len(), 3);
            }
            ''',
            [],
        )

    def test_a_lifetime_does_not_start_a_char_literal(self):
        self.assertHits(
            """
            fn f<'a>(x: &'a str) -> &'a str { x }
            #[test]
            fn t() { std::thread::sleep(d); }
            """,
            ["sleep"],
        )

    def test_a_cfg_test_module_in_mid_file(self):
        src = """
            pub fn real() { std::thread::sleep(Duration::from_millis(1)); }

            #[cfg(test)]
            #[allow(clippy::unwrap_used)]
            mod tests {
                #[test]
                fn t() { std::thread::sleep(Duration::from_millis(1)); }
            }

            pub fn after() { std::thread::sleep(Duration::from_millis(1)); }
            """
        hits, _, _ = scan_files({"server/demo/src/lib.rs": src})
        self.assertEqual([(h.rule, h.line, h.fn) for h in hits], [("sleep", 8, "t")])

    def test_a_cfg_test_mod_declaration_pulls_in_its_file(self):
        hits, _, _ = scan_files(
            {
                "server/demo/src/lib.rs": "#[cfg(test)]\nmod checks;\npub fn f() {}\n",
                "server/demo/src/checks.rs": "#[test]\nfn t() { std::thread::sleep(d); }\n",
                "server/demo/src/other.rs": "fn g() { std::thread::sleep(d); }\n",
            }
        )
        self.assertEqual([(h.rule, h.file) for h in hits], [("sleep", "server/demo/src/checks.rs")])

    def test_a_multi_line_attribute(self):
        self.assertHits(
            """
            #[tokio::test(
                flavor = "current_thread",
                start_paused = true
            )]
            async fn t() { tokio::time::sleep(Duration::from_secs(9)).await; }

            #[test]
            #[ignore = "nightly"
            ]
            fn heavy() { std::thread::sleep(d); }
            """,
            [],
        )

    def test_a_nightly_test_is_skipped(self):
        self.assertHits(
            """
            #[test]
            #[ignore = "nightly"]
            fn heavy() {
                std::thread::sleep(d);
                let c = reqwest::Client::new();
                if true { insta::assert_snapshot!(x); }
            }
            #[test]
            fn light() {}
            """,
            [],
        )

    def test_feature_nightly_markers_are_hits_and_do_not_skip(self):
        table = [
            '#![cfg(feature = "nightly")]',
            '#![cfg_attr(not(feature = "nightly"), ignore)]',
        ]
        for marker in table:
            with self.subTest(marker=marker):
                self.assertHits(
                    """
                    %s
                    #[test]
                    fn heavy() { std::thread::sleep(d); }
                    """
                    % marker,
                    ["ignore-reason", "sleep"],
                )
        self.assertHits(
            """
            #[test]
            #[cfg_attr(not(feature = "nightly"), ignore)]
            fn heavy() { std::thread::sleep(d); }
            """,
            ["ignore-reason", "sleep"],
        )

    def test_cfg_any_test_and_testing_code_is_scanned(self):
        table = [
            "#[cfg(any(test, unix))]\nmod tests {\n    #[test]\n    fn t() { std::thread::sleep(d); }\n}\n",
            '#[cfg(any(test, feature = "testing"))]\npub mod fakes {\n    pub fn fake_clock() { std::thread::sleep(d); }\n}\n',
            '#[cfg(feature = "testing")]\npub fn fake_link() { std::thread::sleep(d); }\n',
            "#[test]\nfn t() { std::thread::sleep(d); }\n",
        ]
        for src in table:
            with self.subTest(src=src):
                hits, _, _ = scan_files({"server/demo/src/lib.rs": "pub fn real() {}\n" + src})
                self.assertEqual([h.rule for h in hits], ["sleep"])

    def test_a_testing_gated_mod_declaration_pulls_in_its_file(self):
        hits, _, _ = scan_files(
            {
                "server/demo/src/lib.rs": '#[cfg(feature = "testing")]\npub mod testing;\n',
                "server/demo/src/testing.rs": "pub fn fake_x() { std::thread::sleep(d); }\n",
            }
        )
        self.assertEqual([(h.rule, h.file) for h in hits], [("sleep", "server/demo/src/testing.rs")])

    def test_cfg_not_test_code_is_not_scanned(self):
        hits, _, _ = scan_files({"server/demo/src/lib.rs": "#[cfg(not(test))]\nmod real {\n    fn f() { std::thread::sleep(d); }\n}\n"})
        self.assertEqual(hits, [])

    def test_fixtures_golden_and_e2e_are_out_of_scope(self):
        hits, _, crates = scan_files(
            {
                "server/demo/tests/fixtures/f.rs": "fn f() { std::thread::sleep(d); }\n",
                "server/h7-core/Cargo.toml": "[package]\n",
                "server/h7-core/tests/t.rs": "fn f() { std::thread::sleep(d); }\n",
                "server/demo/e2e-06/x/Cargo.toml": "[package]\n",
            }
        )
        self.assertEqual(hits, [])
        self.assertEqual(crates, ["server/demo"])


class Allows(RuleCase):
    def test_an_allow_with_a_reason_suppresses_and_is_reported(self):
        hits, allows, _ = scan_files(
            {
                "server/demo/tests/t.rs": textwrap.dedent(
                    """
                    #[test]
                    fn t() {
                        // test-rules: allow(sleep): the contract is a blocking wait
                        std::thread::sleep(d);
                        std::thread::sleep(d); // test-rules: allow(sleep): same line
                    }
                    """
                )
            }
        )
        self.assertEqual(hits, [])
        self.assertEqual([(a.rule, a.line) for a in allows], [("sleep", 5), ("sleep", 6)])

    def test_an_allow_that_suppresses_nothing_is_reported_stale(self):
        tree = Tree(
            {
                "server/demo/tests/t.rs": """
                #[test]
                fn t() {
                    // test-rules: allow(sleep): no longer sleeps
                    let x = 1;
                }
                """
            }
        )
        try:
            hits, allows, stale, _ = check.scan_all(tree.root)
            self.assertEqual((hits, allows), ([], []))
            self.assertEqual([(a.rule, a.line) for a in stale], [("sleep", 4)])
        finally:
            tree.close()

    def test_an_allow_without_a_reason_is_itself_a_hit(self):
        self.assertHits(
            """
            #[test]
            fn t() {
                // test-rules: allow(sleep)
                std::thread::sleep(d);
            }
            """,
            ["allow-reason", "sleep"],
        )

    def test_an_allow_for_an_unknown_rule_is_a_hit(self):
        self.assertHits(
            """
            // test-rules: allow(sleeep): typo
            #[test]
            fn t() {}
            """,
            ["allow-reason"],
        )


class Enforcement(unittest.TestCase):
    def run_main(self, tree: Tree, *args: str, gha: bool = False):
        out = io.StringIO()
        old = os.environ.pop("GITHUB_ACTIONS", None)
        if gha:
            os.environ["GITHUB_ACTIONS"] = "true"
        try:
            with contextlib.redirect_stdout(out):
                code = check.main([str(tree.root), *args])
        finally:
            os.environ.pop("GITHUB_ACTIONS", None)
            if old is not None:
                os.environ["GITHUB_ACTIONS"] = old
        return code, out.getvalue()

    def test_hits_fail_only_in_enforced_crates(self):
        src = {"server/demo/tests/t.rs": "#[test]\nfn t() { std::thread::sleep(d); }\n"}
        report = Tree(src, enforced="# nothing enforced\n")
        enforce = Tree(src, enforced="# comment\nserver/demo\n")
        try:
            code, out = self.run_main(report, gha=True)
            self.assertEqual(code, 0)
            self.assertIn("::warning file=server/demo/tests/t.rs,line=2::test-rules: sleep server/demo/tests/t.rs:2 t:", out)
            self.assertEqual(self.run_main(report, "--all")[0], 1)
            code, out = self.run_main(enforce, gha=True)
            self.assertEqual(code, 1)
            self.assertIn("::error file=server/demo/tests/t.rs,line=2::", out)
        finally:
            report.close()
            enforce.close()

    def test_an_enforced_entry_that_is_not_a_crate_is_an_error(self):
        tree = Tree({"server/demo/tests/t.rs": "#[test]\nfn t() {}\n"}, enforced="server/demo\nserver/dmeo\n")
        try:
            with contextlib.redirect_stderr(io.StringIO()) as err:
                self.assertEqual(self.run_main(tree)[0], 2)
            self.assertIn("server/dmeo", err.getvalue())
        finally:
            tree.close()

    def test_a_star_enforces_every_crate(self):
        tree = Tree({"server/demo/tests/t.rs": "#[test]\nfn t() { std::thread::sleep(d); }\n"}, enforced="*\n")
        try:
            self.assertEqual(self.run_main(tree)[0], 1)
        finally:
            tree.close()


class OneBinary(unittest.TestCase):
    def test_a_new_top_level_test_file_beside_tests_it_fails(self):
        tree = Tree(
            {
                "server/demo/tests/it/main.rs": "mod a;\n",
                "server/demo/tests/it/a.rs": "#[test]\nfn t() {}\n",
                "server/demo/tests/new.rs": "#[test]\nfn t() {}\n",
                "server/h7-old/Cargo.toml": "[package]\n",
                "server/h7-old/tests/it/main.rs": "\n",
                "server/h7-old/tests/x.rs": "\n",
            }
        )
        try:
            self.assertEqual(check.one_binary(tree.root), ["server/demo/tests/new.rs", "server/h7-old/tests/x.rs"])
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(check.main([str(tree.root)]), 1)
            self.assertIn("test-rules: one-binary server/demo/tests/new.rs:", out.getvalue())
        finally:
            tree.close()

    def test_helpers_in_subfolders_and_crates_without_tests_it_pass(self):
        tree = Tree(
            {
                "server/demo/tests/it/main.rs": "mod a;\n",
                "server/demo/tests/it/a.rs": "#[test]\nfn t() {}\n",
                "server/demo/tests/support/mod.rs": "\n",
                "server/other/Cargo.toml": "[package]\n",
                "server/other/tests/t.rs": "#[test]\nfn t() {}\n",
            }
        )
        try:
            self.assertEqual(check.one_binary(tree.root), [])
        finally:
            tree.close()


class RealRepo(unittest.TestCase):
    def test_the_enforced_crates_have_no_hits(self):
        hits, _, crates = check.scan(REPO)
        self.assertIn("server/errors", crates)
        enforced = check.load_enforced(REPO)
        self.assertEqual(sorted(e for e in enforced if e != "*" and e not in crates), [])
        failing = [h.text() for h in hits if check.is_enforced(h.crate, enforced) and not h.warn_only]
        failing += check.one_binary(REPO)
        self.assertEqual(failing, [])


if __name__ == "__main__":
    unittest.main()
