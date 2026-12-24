import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import verify_web as runner


class WebVerificationTests(unittest.TestCase):
    def simulate(self, flags, fail, *, expected_helper=None):
        def run(argv, env, log, timeout):
            self.assertNotIn("SOROTTE_CLIENT_CONFIG_PATH", env)
            self.assertEqual(Path(env["WEB_TEST_OUTPUT"]), log.parent)
            if "scripts/web-smoke.cjs" in argv:
                self.assertTrue((Path(env["WEB_TEST_BUILD"]) / "player.wasm").exists())
            if log.parent.name.startswith("live-mpv"):
                self.assertEqual(env.get("WEB_TEST_YTDLP"), expected_helper)
                self.assertEqual(env.get("WEB_TEST_LONG_SEEK"), "1" if "--long-seek" in flags else None)
                (log.parent / "startup.json").write_text('{"earlyEof":true,"recovered":true}', encoding="utf-8")
            else:
                self.assertNotIn("WEB_TEST_YTDLP", env)
                self.assertNotIn("WEB_TEST_LONG_SEEK", env)
            log.write_text("fixture", encoding="utf-8")
            return "failed" if log.parent.name == fail else "passed"

        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            (root / "node_modules/playwright").mkdir(parents=True)
            (root / "target/debug").mkdir(parents=True)
            for name in ("sorotte-cli", "sorotte-server", "sorotte-web"):
                (root / "target/debug" / (name + (".exe" if runner.WINDOWS else ""))).touch()
            wasm = root / "target" / runner.WASM / "release/sorotte_web_player.wasm"
            wasm.parent.mkdir(parents=True)
            wasm.touch()
            with (mock.patch.object(runner, "ROOT", root), mock.patch.object(runner, "WEB", root),
                  mock.patch.object(runner, "execute", run),
                  mock.patch.object(runner.subprocess, "check_output", return_value="head"),
                  mock.patch.dict(os.environ, {"SOROTTE_CLIENT_CONFIG_PATH": "personal.ini"}),
                  mock.patch.object(sys, "argv", ["verify_web.py", *flags]),
                  contextlib.redirect_stdout(io.StringIO())):
                code = runner.main()
            report = json.loads(next(root.rglob("report.json")).read_text(encoding="utf-8"))
            self.assertEqual(code, int(report["status"] != "passed"))
            return report

    def test_failures_do_not_cancel_other_cases_or_disappear_on_repeat(self):
        report = self.simulate(["--only", "audio", "playlist", "--repeat", "2"], "audio-1")
        self.assertEqual(report["local_failures"], ["audio-1"])
        self.assertEqual(report["results"][-1]["name"], "playlist-2")
        self.assertEqual(report["results"][-1]["status"], "passed")

    def test_temporary_windows_report_reader_does_not_interrupt_the_suite(self):
        replace = Path.replace
        denied = False

        def reader(source, destination):
            nonlocal denied
            if not denied and destination.name == "report.json" and destination.exists():
                denied = True
                self.assertEqual(json.loads(destination.read_text(encoding="utf-8"))["status"], "running")
                error = PermissionError("report open in a reader")
                error.winerror = 5
                raise error
            return replace(source, destination)

        with mock.patch.object(Path, "replace", reader):
            report = self.simulate(["--only", "audio", "playlist"], "audio")
        self.assertTrue(denied)
        self.assertEqual(report["local_failures"], ["audio"])
        self.assertEqual(report["results"][-1]["name"], "playlist")

    def test_persistent_report_denial_is_bounded_and_visible(self):
        error = PermissionError("report write denied")
        error.winerror = 5
        with (mock.patch.object(Path, "replace", side_effect=error) as replace,
              mock.patch.object(runner.time, "sleep"),
              self.assertRaises(PermissionError)):
            self.simulate(["--only", "playlist"], None)
        self.assertGreater(replace.call_count, 1)
        self.assertLessEqual(replace.call_count, 10)

    def test_no_stale_binary_when_player_build_fails(self):
        report = self.simulate(["--only", "playlist"], "player")
        self.assertEqual(report["local_failures"], ["player", "session", "playlist"])
        self.assertEqual(report["results"][-1]["status"], "blocked")

    def test_live_failures_are_distinct_and_opt_in(self):
        offline = self.simulate([], "live-browser")
        self.assertNotIn("live-browser", offline["scenarios"])
        report = self.simulate(["--only", "auth", "--live"], "live-browser")
        self.assertEqual(report["local_failures"], [])
        self.assertEqual(report["live_failures"], ["live-browser"])

    def test_live_mpv_records_retries_and_scopes_the_helper_override(self):
        report = self.simulate(["--only", "live-browser", "live-mpv", "--repeat", "2",
                                "--long-seek", "--yt-dlp", sys.executable], None,
                               expected_helper=str(Path(sys.executable).resolve()))
        mpv = [r for r in report["results"] if r["name"].startswith("live-mpv")]
        self.assertEqual(len(mpv), 2)
        for result in mpv:
            self.assertEqual(result["status"], "passed")
            self.assertEqual(result["startup"], {"earlyEof": True, "recovered": True})

    def test_stock_browser_requires_explicit_selection_and_disposable_build(self):
        self.assertNotIn("live-stock", self.simulate(["--live"], None)["scenarios"])
        with mock.patch.dict(os.environ, {"BRAVE": "browser"}):
            report = self.simulate(["--only", "live-stock"], "live-stock")
        self.assertEqual(report["live_failures"], ["live-stock"])
        self.assertEqual(report["local_failures"], [])

    def test_personal_services_require_explicit_selection(self):
        public = self.simulate(["--live"], None)
        self.assertFalse(set(public["scenarios"]).intersection(runner.PRIVATE))
        with mock.patch.dict(os.environ, {"BRAVE": "browser"}):
            report = self.simulate(["--only", "live-server", "live-plex", "live-hosted"], "live-plex")
        self.assertEqual([r["name"] for r in report["results"]], ["live-server", "live-plex", "live-hosted"])
        self.assertEqual(report["live_failures"], ["live-plex"])
        self.assertEqual(report["local_failures"], [])

    def test_timeout_terminates_a_real_child(self):
        with tempfile.TemporaryDirectory() as temp:
            status = runner.execute([sys.executable, "-c", "import time; time.sleep(30)"],
                                    runner.environment(), Path(temp) / "log", 0.5)
            self.assertEqual(status, "timeout")


if __name__ == "__main__":
    unittest.main()
