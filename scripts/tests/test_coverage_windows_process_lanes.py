from __future__ import annotations

import copy
import json
import os
import pathlib
import shlex
import stat
import sys
import tempfile
import unittest
from types import SimpleNamespace

from scripts.verification_tools import pins as verification_pins

VERIFICATION_PINS = verification_pins()


sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import coverage_profile_lanes as common  # noqa: E402
import coverage_windows_process_lanes as lanes  # noqa: E402


def command_result(
    stdout: bytes,
    *,
    stderr: bytes = b"",
    returncode: int = 0,
    command: tuple[str, ...] = ("fixture",),
) -> common.CommandResult:
    return common.CommandResult(
        command=command,
        returncode=returncode,
        stdout=stdout,
        stderr=stderr,
        duration_seconds=0.01,
    )


class WindowsProcessCoverageLaneTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.temporary.name)
        (self.root / "Cargo.toml").write_text(
            "[workspace]\n",
            encoding="utf-8",
        )
        self.target = self.root / pathlib.Path(lanes.TARGET_DIR)
        self.target.mkdir(parents=True)

    def tearDown(self) -> None:
        self.temporary.cleanup()

    def test_show_env_requests_stable_posix_shell_output(self) -> None:
        self.assertEqual(
            lanes.SHOW_ENV_COMMAND,
            ("cargo", "llvm-cov", "show-env", "--sh"),
        )

    def show_env_output(
        self,
        *,
        shell_quote: bool = True,
        **overrides: str,
    ) -> bytes:
        wrapper = self.root / (
            "cargo-llvm-cov.exe" if os.name == "nt" else "cargo-llvm-cov"
        )
        values = {
            "LLVM_PROFILE_FILE": str(
                self.target / "fixture-%p-%32m.profraw"
            ),
            "__CARGO_LLVM_COV_RUSTC_WRAPPER": "1",
            "__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS": (
                "-C\x1finstrument-coverage\x1f--cfg=coverage"
            ),
            "__CARGO_LLVM_COV_RUSTC_WRAPPER_CRATE_NAMES": ",".join(
                sorted(lanes.REQUIRED_INSTRUMENTED_CRATES)
            ),
            "RUSTC_WRAPPER": str(wrapper),
            "CARGO_LLVM_COV": "1",
            "CARGO_LLVM_COV_SHOW_ENV": "1",
            "CARGO_LLVM_COV_TARGET_DIR": str(self.target),
            "CARGO_LLVM_COV_BUILD_DIR": str(self.target),
        }
        values.update(overrides)
        render = shlex.quote if shell_quote else str
        return (
            "\n".join(
                f"export {key}={render(value)}"
                for key, value in values.items()
            )
            + "\n"
        ).encode("utf-8")

    @staticmethod
    def log_metadata(lane: str, stream: str) -> dict[str, object]:
        return {
            "path": (
                "target/verification/coverage-windows-process-logs/"
                f"{lane}.{stream}.log"
            ),
            "size_bytes": 0,
            "sha256": common.sha256(b""),
        }

    def source_identity(self) -> dict[str, object]:
        tracked_digest = common.sha256(b"")
        untracked: list[dict[str, object]] = []
        return {
            "head_command": list(lanes.HEAD_COMMAND),
            "head_commit": "a" * 40,
            "tracked_diff_command": list(lanes.TRACKED_DIFF_COMMAND),
            "tracked_diff_size_bytes": 0,
            "tracked_diff_sha256": tracked_digest,
            "untracked_command": list(lanes.UNTRACKED_COMMAND),
            "untracked_file_count": 0,
            "untracked_files": untracked,
            "is_clean": True,
            "working_tree_sha256": lanes.working_tree_digest(
                tracked_digest,
                untracked,
            ),
        }

    def lane_entry(
        self,
        lane: str,
        index: int,
    ) -> dict[str, object]:
        if lane in lanes.PROFILE_LANES:
            deltas = [
                {
                    "path": f"{lanes.TARGET_DIR}/{lane}.profraw",
                    "size_bytes": 3,
                    "sha256": common.sha256(b"raw"),
                }
            ]
            before, after = index, index + 1
        else:
            deltas = []
            before = after = len(lanes.PROFILE_LANES)
        return {
            "status": "passed",
            "command": list(lanes.LANE_COMMANDS[lane]),
            "instrumentation": lanes.LANE_INSTRUMENTATION[lane],
            "environment_overrides": list(
                lanes.LANE_ENVIRONMENT_OVERRIDES[lane]
            ),
            "exit_code": 0,
            "duration_seconds": 0.01,
            "stdout": self.log_metadata(lane, "stdout"),
            "stderr": self.log_metadata(lane, "stderr"),
            "profile_count_before": before,
            "profile_count_after": after,
            "profile_delta_count": len(deltas),
            "profile_deltas": deltas,
            "profile_removed_count": 0,
            "oracle": (lanes.libtest_oracle(lane, self.libtest_output(lane), b"")
                       if lane in lanes.PROFILE_LANES else {"kind": "llvm-profile-merge", "summary_detected": True}),
            "errors": [],
        }

    def valid_report(self) -> dict[str, object]:
        return {
            "schema_version": lanes.SCHEMA_VERSION,
            "kind": lanes.REPORT_KIND,
            "status": "passed",
            "source_identity": self.source_identity(),
            "producer": {
                "cargo_llvm_cov": {
                    "version": lanes.PINNED_CARGO_LLVM_COV_VERSION,
                    "command": list(lanes.VERSION_COMMAND),
                },
                "rustc": {
                    "command": list(lanes.RUSTC_COMMAND),
                    "release": lanes.PINNED_RUST_RELEASE,
                    "commit_hash": lanes.PINNED_RUST_COMMIT,
                    "commit_date": "2026-07-14",
                    "host": lanes.PINNED_RUST_HOST,
                    "llvm_version": lanes.PINNED_LLVM_VERSION,
                },
                "platform": {
                    "system": "Windows",
                    "architecture": "x86_64",
                    "rust_host": lanes.PINNED_RUST_HOST,
                    "compatibility_domain": lanes.COMPATIBILITY_DOMAIN,
                },
            },
            "coverage_boundary": {
                "interactive_native_included": False,
                "interactive_native_reason": lanes.NATIVE_EXCLUSION_REASON,
                "profile_merge_scope": lanes.COMPATIBILITY_DOMAIN,
            },
            "instrumentation_environment": {
                "keys": sorted(common.EXPECTED_SHOW_ENV_KEYS),
                "profile_pattern": (
                    f"{lanes.TARGET_DIR}/fixture-%p-%32m.profraw"
                ),
                "target_dir": lanes.TARGET_DIR,
                "build_dir": lanes.TARGET_DIR,
                "crate_count": len(lanes.REQUIRED_INSTRUMENTED_CRATES),
                "required_crates": sorted(
                    lanes.REQUIRED_INSTRUMENTED_CRATES
                ),
            },
            "profile_reset": {
                "kind": "fresh-profile-reset",
                "profile_root": lanes.TARGET_DIR,
                "removed_raw_profile_count": 2,
                "removed_merged_profile_count": 1,
                "remaining_raw_profile_count": 0,
                "remaining_merged_profile_count": 0,
            },
            "lane_order": list(lanes.LANE_ORDER),
            "lanes": {
                lane: self.lane_entry(lane, index)
                for index, lane in enumerate(lanes.LANE_ORDER)
            },
            "errors": [],
        }

    @staticmethod
    def libtest_output(lane: str, *, extra: tuple[str, ...] = (), filtered: int | None = None) -> bytes:
        tests = sorted([*lanes.REQUIRED_TESTS[lane], *extra])
        if filtered is None:
            filtered = 0 if lane in lanes.FULL_SUITE_LANES else 99
        test_noun = "test" if len(tests) == 1 else "tests"
        lines = [f"running {len(tests)} {test_noun}"]
        lines.extend(f"test {test} ... ok" for test in tests)
        lines.append(
            f"test result: ok. {len(tests)} passed; 0 failed; 0 ignored; "
            f"0 measured; {filtered} filtered out; "
            "finished in 0.10s"
        )
        return ("\n".join(lines) + "\n").encode("utf-8")

    def test_rustc_identity_is_exactly_pinned(self) -> None:
        output = b"\n".join(
            [
                f"rustc {VERIFICATION_PINS['tools']['rust']} ({VERIFICATION_PINS['rust-windows']['commit'][:9]} 2026-09-01)".encode(),
                b"binary: rustc",
                f"commit-hash: {lanes.PINNED_RUST_COMMIT}".encode(),
                b"commit-date: 2026-09-01",
                f"host: {lanes.PINNED_RUST_HOST}".encode(),
                f"release: {lanes.PINNED_RUST_RELEASE}".encode(),
                f"LLVM version: {lanes.PINNED_LLVM_VERSION}".encode(),
                b"",
            ]
        )
        identity = lanes.parse_rustc_identity(command_result(output))
        self.assertEqual(identity["host"], lanes.PINNED_RUST_HOST)
        self.assertEqual(identity["commit_hash"], lanes.PINNED_RUST_COMMIT)

        # These corruptions remain independent of the approved pin values.
        for before, after in (
            (f"release: {lanes.PINNED_RUST_RELEASE}", "release: 0.0.0"),
            (f"commit-hash: {lanes.PINNED_RUST_COMMIT}", "commit-hash: " + "0" * 40),
            (f"host: {lanes.PINNED_RUST_HOST}", "host: x86_64-unknown-linux-gnu"),
            (f"LLVM version: {lanes.PINNED_LLVM_VERSION}", "LLVM version: 0.0.0"),
        ):
            with self.subTest(field=before), self.assertRaises(common.CoverageProfileLaneError):
                lanes.parse_rustc_identity(command_result(output.replace(before.encode(), after.encode())))

    def test_untracked_source_status_rejects_links_and_windows_reparse_points(
        self,
    ) -> None:
        regular = SimpleNamespace(st_mode=stat.S_IFREG, st_file_attributes=0)
        symbolic_link = SimpleNamespace(
            st_mode=stat.S_IFLNK,
            st_file_attributes=0,
        )
        reparse_point = SimpleNamespace(
            st_mode=stat.S_IFREG,
            st_file_attributes=getattr(
                stat,
                "FILE_ATTRIBUTE_REPARSE_POINT",
                0x400,
            ),
        )

        self.assertFalse(lanes.is_link_or_reparse_status(regular))
        self.assertTrue(lanes.is_link_or_reparse_status(symbolic_link))
        self.assertTrue(lanes.is_link_or_reparse_status(reparse_point))

    def test_show_env_requires_isolation_and_all_process_crates(self) -> None:
        environment, summary, root = lanes.parse_show_env(
            command_result(self.show_env_output()),
            repo_root=self.root,
        )
        self.assertEqual(root, self.target)
        self.assertEqual(
            set(summary["required_crates"]),
            lanes.REQUIRED_INSTRUMENTED_CRATES,
        )
        self.assertEqual(set(environment), common.EXPECTED_SHOW_ENV_KEYS)

        outside = self.root / "target" / "wrong"
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "isolated",
        ):
            lanes.parse_show_env(
                command_result(
                    self.show_env_output(
                        CARGO_LLVM_COV_TARGET_DIR=str(outside),
                        CARGO_LLVM_COV_BUILD_DIR=str(outside),
                    )
                ),
                repo_root=self.root,
            )

        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "required instrumented crates",
        ):
            lanes.parse_show_env(
                command_result(
                    self.show_env_output(
                        __CARGO_LLVM_COV_RUSTC_WRAPPER_CRATE_NAMES=(
                            "sorotte_gui_updater"
                        )
                    )
                ),
                repo_root=self.root,
            )

    def test_show_env_accepts_quoted_dynamic_merge_pool(self) -> None:
        profile_pattern = self.target / "fixture-%p-%4m.profraw"
        environment, summary, root = lanes.parse_show_env(
            command_result(
                self.show_env_output(
                    shell_quote=True,
                    LLVM_PROFILE_FILE=str(profile_pattern),
                )
            ),
            repo_root=self.root,
        )
        self.assertEqual(
            environment["LLVM_PROFILE_FILE"],
            str(profile_pattern),
        )
        self.assertEqual(
            summary["profile_pattern"],
            f"{lanes.TARGET_DIR}/fixture-%p-%4m.profraw",
        )
        self.assertEqual(root, self.target)

    def test_exact_libtest_oracle_accepts_every_lane(self) -> None:
        for lane in lanes.PROFILE_LANES:
            with self.subTest(lane=lane):
                oracle = lanes.libtest_oracle(
                    lane,
                    self.libtest_output(lane),
                    b"",
                )
                self.assertGreater(oracle["passed"], 0)
                self.assertEqual(
                    oracle["tests"],
                    sorted(lanes.REQUIRED_TESTS[lane]),
                )

    def test_complete_updater_lane_requires_regressions_and_rejects_partial_or_ignored_runs(self) -> None:
        lane = "updater-transaction-process"
        complete = self.libtest_output(lane)
        fixture_test = b"tests::windows_link_fixture_replaces_an_input_while_its_original_handle_is_open"
        for faulty in (
            complete.replace(b"test " + fixture_test + b" ... ok\n", b""),
            complete.replace(b"test result:", b"test tests::unreviewed_updater_case ... ok\ntest result:"),
            complete.replace(b"test " + fixture_test + b" ... ok", b"test " + fixture_test + b" ... ignored"),
        ):
            with self.subTest(output=faulty), self.assertRaises(common.CoverageProfileLaneError):
                lanes.libtest_oracle(lane, faulty, b"")

    def test_new_selected_tests_run_without_updating_required_regressions(self) -> None:
        cases = {
            "updater-transaction-process": "tests::new_updater_regression",
            "updater-installed-self-replacement": "new_installed_regression",
            "media-tool-process": "app::media_match_support::process_fault_tests::new_media_regression",
            "shared-settings-reader": "sorotte_ini::read_transaction_tests::new_reader_regression",
        }
        for lane, added in cases.items():
            with self.subTest(lane=lane):
                output = self.libtest_output(lane, extra=(added,))
                oracle = lanes.libtest_oracle(lane, output, b"")
                self.assertIn(added, oracle["tests"])
                report = self.valid_report()
                report["lanes"][lane]["oracle"] = oracle
                lanes.validate_report_document(report)

    def test_shared_settings_reader_lane_preserves_acl_coverage_and_exact_registered_parents(self) -> None:
        lane = "shared-settings-reader"
        expected = lanes.REQUIRED_TESTS[lane]
        self.assertIn(lanes.SETTINGS_READER_PREFIX + "windows_case_aliases_share_the_read_lock_and_relocation_identity", expected)
        for parent in ("cross_process_reader_waits_through_a_writer_owned_missing_name",
                       "cross_process_reader_observes_clear_only_after_the_writer_unlocks"):
            self.assertIn(lanes.SETTINGS_READER_PREFIX + parent, expected)
        self.assertEqual(lanes.LANE_COMMANDS[lane][-2:], ("--skip", lanes.SETTINGS_READER_FIXTURE))
        self.assertEqual(len(lanes.REQUIRED_TESTS["private-settings"]), 4)
        self.assertIn("sorotte_ini::windows_tests::", lanes.LANE_COMMANDS["private-settings"])

    def test_shared_settings_reader_rejects_missing_extra_ignored_or_standalone_helper_results(self) -> None:
        lane = "shared-settings-reader"
        complete = self.libtest_output(lane)
        parent = (lanes.SETTINGS_READER_PREFIX + "cross_process_reader_waits_through_a_writer_owned_missing_name").encode()
        for faulty in (
            complete.replace(b"test " + parent + b" ... ok\n", b""),
            complete.replace(b"test result:", b"test unreviewed_reader ... ok\ntest result:"),
            complete.replace(b"test " + parent + b" ... ok", b"test " + parent + b" ... ignored"),
            complete.replace(b"test result:", b"test " + lanes.SETTINGS_READER_FIXTURE.encode() + b" ... ok\ntest result:"),
        ):
            with self.subTest(output=faulty), self.assertRaises(common.CoverageProfileLaneError):
                lanes.libtest_oracle(lane, faulty, b"")

    def test_libtest_oracle_requires_rust_singular_one_test_grammar(self) -> None:
        lane = "server-platform-signal"
        output = self.libtest_output(lane)
        self.assertIn(b"running 1 test\n", output)
        lanes.libtest_oracle(lane, output, b"")

        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "exactly one non-zero running count",
        ):
            lanes.libtest_oracle(
                lane,
                output.replace(b"running 1 test", b"running 1 tests"),
                b"",
            )

    def test_libtest_oracle_rejects_zero_partial_extra_and_skip(self) -> None:
        lane = "mpv-external-process"
        complete = self.libtest_output(lane)
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "required test selection|running count",
        ):
            lanes.libtest_oracle(
                lane,
                complete.replace(
                    lanes.REQUIRED_TESTS[lane][0].encode(),
                    b"tests::missing",
                ),
                b"",
            )
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "required test selection|running count",
        ):
            lanes.libtest_oracle(
                lane,
                complete.replace(
                    b"test result:",
                    b"test tests::unexpected ... ok\ntest result:",
                ),
                b"",
            )
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "executed zero tests",
        ):
            lanes.libtest_oracle(lane, b"running 0 tests\n", b"")
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "skipped-oracle markers",
        ):
            lanes.libtest_oracle(
                lane,
                complete,
                b"assertion skipped due to missing dependency",
            )

    def test_unrelated_filtered_counts_are_observations_in_producer_and_report(self) -> None:
        lane = "media-tool-process"
        for filtered in (0, 1188, 1189, 1200):
            with self.subTest(filtered=filtered):
                oracle = lanes.libtest_oracle(lane, self.libtest_output(lane, filtered=filtered), b"")
                self.assertEqual(oracle["filtered_out"], filtered)
                report = self.valid_report()
                report["lanes"][lane]["oracle"] = oracle
                lanes.validate_report_document(report)

    def test_required_execution_rejects_missing_names_even_with_consistent_totals(self) -> None:
        lane = "media-tool-process"
        original = self.libtest_output(lane)
        required = lanes.REQUIRED_TESTS[lane][0]
        # A same-count substitution cannot hide removal of a required behavior.
        replaced = original.replace(required.encode(), b"app::media_match_support::process_fault_tests::replacement")
        with self.assertRaisesRegex(common.CoverageProfileLaneError, "missing="):
            lanes.libtest_oracle(lane, replaced, b"")

    def test_complete_suite_must_not_filter_and_focused_suite_must_not_run_helper(self) -> None:
        for lane in lanes.FULL_SUITE_LANES:
            with self.subTest(lane=lane), self.assertRaises(common.CoverageProfileLaneError):
                lanes.libtest_oracle(lane, self.libtest_output(lane, filtered=1), b"")
        lane = "shared-settings-reader"
        for extra in (lanes.SETTINGS_READER_FIXTURE, "unrelated::reader"):
            with self.subTest(extra=extra), self.assertRaisesRegex(common.CoverageProfileLaneError, "outside="):
                lanes.libtest_oracle(lane, self.libtest_output(lane, extra=(extra,)), b"")

    def test_result_accounting_rejects_duplicates_failures_ignores_and_malformed_summaries(self) -> None:
        lane = "media-tool-process"
        good = self.libtest_output(lane)
        first = f"test {lanes.REQUIRED_TESTS[lane][0]} ... ok\n".encode()
        cases = {
            "duplicate-result": good + first,
            "failed-result": good.replace(first, first.replace(b" ... ok", b" ... FAILED")),
            "ignored-result": good.replace(first, first.replace(b" ... ok", b" ... ignored")),
            "failed-summary": good.replace(b"0 failed", b"1 failed"),
            "ignored-summary": good.replace(b"0 ignored", b"1 ignored"),
            "measured-summary": good.replace(b"0 measured", b"1 measured"),
            "negative-filtered": good.replace(b"99 filtered", b"-1 filtered"),
            "duplicate-header": good + b"running 1 test\n",
            "duplicate-summary": good + good.splitlines()[-1] + b"\n",
            "invalid-encoding": good + b"\xff",
        }
        for name, output in cases.items():
            with self.subTest(name=name), self.assertRaises(common.CoverageProfileLaneError):
                lanes.libtest_oracle(lane, output, b"")

    def test_persisted_result_rejects_inconsistent_counts_types_and_missing_required_tests(self) -> None:
        lane = "media-tool-process"
        wrong_total = len(lanes.REQUIRED_TESTS[lane]) + 1
        for field, value in (("passed", wrong_total), ("passed", True), ("failed", False),
                             ("ignored", 1), ("filtered_out", -1), ("filtered_out", False),
                             ("skip_markers", ["missing tool"]), ("tests", ["replacement"])):
            with self.subTest(field=field, value=value):
                report = self.valid_report()
                report["lanes"][lane]["oracle"][field] = value
                with self.assertRaises(common.CoverageProfileLaneError):
                    lanes.validate_report_document(report)

    def test_complete_report_validates_without_mutation(self) -> None:
        report = self.valid_report()
        before = copy.deepcopy(report)
        self.assertIs(lanes.validate_report_document(report), report)
        self.assertEqual(report, before)

    def test_report_rejects_missing_profile_delta_and_discontinuity(self) -> None:
        report = self.valid_report()
        entry = report["lanes"]["mpv-named-pipe"]
        entry["profile_delta_count"] = 0
        entry["profile_deltas"] = []
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "produced no fresh instrumented profile",
        ):
            lanes.validate_report_document(report)

        report = self.valid_report()
        report["lanes"]["mpv-named-pipe"]["profile_count_before"] = 0
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "not continuous",
        ):
            lanes.validate_report_document(report)

        report = self.valid_report()
        report["lanes"]["merge-check"]["profile_delta_count"] = False
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "must be an integer",
        ):
            lanes.validate_report_document(report)

    def test_report_rejects_native_overclaim_and_cross_domain_profile(self) -> None:
        report = self.valid_report()
        report["coverage_boundary"]["interactive_native_included"] = True
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "overclaims native UI",
        ):
            lanes.validate_report_document(report)

        report = self.valid_report()
        delta = report["lanes"]["mpv-named-pipe"]["profile_deltas"][0]
        delta["path"] = "target/linux.profraw"
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "escaped the isolated target",
        ):
            lanes.validate_report_document(report)

    def test_report_rejects_command_or_exact_oracle_drift(self) -> None:
        report = self.valid_report()
        report["lanes"]["media-tool-process"]["command"] = ["cargo", "test"]
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "command drifted",
        ):
            lanes.validate_report_document(report)

        report = self.valid_report()
        report["lanes"]["mpv-external-process"]["oracle"]["passed"] = 0
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "passed must be an integer",
        ):
            lanes.validate_report_document(report)

    def test_source_identity_binds_dirty_content_and_inventory(self) -> None:
        report = self.valid_report()
        source = report["source_identity"]
        source["untracked_file_count"] = 1
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "count does not match",
        ):
            lanes.validate_report_document(report)

        report = self.valid_report()
        report["source_identity"]["tracked_diff_sha256"] = "b" * 64
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "working-tree digest",
        ):
            lanes.validate_report_document(report)

    def test_strict_loader_rejects_failed_duplicate_or_unknown_report(
        self,
    ) -> None:
        report = self.valid_report()
        report["status"] = "failed"
        report["errors"] = ["lane failed"]
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "status is 'failed'",
        ):
            lanes.validate_report_document(report)

        report = self.valid_report()
        report["unreviewed"] = True
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "fields do not match schema",
        ):
            lanes.validate_report_document(report)

        path = self.root / "report.json"
        report = self.valid_report()
        raw = json.dumps(report).replace(
            f'"kind": "{lanes.REPORT_KIND}"',
            f'"kind": "{lanes.REPORT_KIND}", "kind": "{lanes.REPORT_KIND}"',
            1,
        )
        path.write_text(raw, encoding="utf-8")
        with self.assertRaisesRegex(
            common.CoverageProfileLaneError,
            "duplicate_key",
        ):
            lanes.strict_load_report(path)

    def test_lane_commands_cannot_invoke_interactive_native_smoke(self) -> None:
        joined = "\n".join(
            " ".join(command) for command in lanes.LANE_COMMANDS.values()
        ).lower()
        self.assertNotIn("gui-native-smoke", joined)
        self.assertNotIn("sorotte-gui-native-smoke", joined)
        for lane, command in lanes.LANE_COMMANDS.items():
            with self.subTest(lane=lane):
                self.assertIsInstance(command, tuple)
                self.assertEqual(command[0], "cargo")
                self.assertFalse(any("\n" in argument for argument in command))


if __name__ == "__main__":
    unittest.main()
