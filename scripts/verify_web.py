#!/usr/bin/env python3
"""Run isolated Sorotte Web checks. See docs/WEB.md for the coverage matrix."""
import argparse
import datetime
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
WEB = ROOT / "crates/sorotte-web"
WASM = "wasm32-unknown-unknown"
LOCAL = ("ordering", "history", "mobile", "completion", "auth", "controls", "folders", "plex-login", "playlist", "audio", "local-plex", "legacy",
         "plex", "cross-plex", "room", "youtube", "youtube-web", "ac3")
LIVE = ("live-browser", "live-mpv")
PRIVATE = ("live-server", "live-plex", "live-integration", "live-desktop", "live-hosted")
WINDOWS = sys.platform == "win32"


def discover(env, key, command, *locations):
    value = env.get(key) or shutil.which(command)
    if not value:
        value = next((str(p) for p in locations if p.is_file()), None)
    if value:
        env[key] = value


def environment():
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("SOROTTE_")}
    env["CARGO_TARGET_DIR"] = str(ROOT / "target")
    env.pop("NODE_PATH", None)
    env.pop("WEB_TEST_YTDLP", None)
    env.pop("WEB_TEST_LONG_SEEK", None)
    discover(env, "BRAVE", "brave-browser")
    if WINDOWS:
        programs = Path(env["PROGRAMFILES"])
        tools = Path(env["APPDATA"]) / "Sorotte/tools"
        discover(env, "MPV", "mpv", programs / "mpv/mpv.exe")
        discover(env, "FFMPEG", "ffmpeg", tools / "media-match/bin/ffmpeg.exe")
        brave = "BraveSoftware/Brave-Browser/Application/brave.exe"
        discover(env, "BRAVE", "brave", programs / brave, Path(env["LOCALAPPDATA"]) / brave)
    else:
        discover(env, "MPV", "mpv")
        discover(env, "FFMPEG", "ffmpeg")
    return env


def execute(argv, env, log, timeout):
    """A failed/hung scenario must not leave its browser, gateway or mpv behind."""
    with log.open("w", encoding="utf-8") as stream:
        print("$", *argv, file=stream, flush=True)
        try:
            process = subprocess.Popen(
                argv, cwd=ROOT, env=env, stdout=stream, stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL, start_new_session=not WINDOWS,
                creationflags=subprocess.CREATE_NEW_PROCESS_GROUP if WINDOWS else 0,
            )
        except OSError as exc:
            print(exc, file=stream)
            return "unavailable"
        try:
            return "passed" if process.wait(timeout) == 0 else "failed"
        except (subprocess.TimeoutExpired, KeyboardInterrupt) as exc:
            if process.poll() is None:
                if WINDOWS:
                    subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                                   stdout=stream, stderr=subprocess.STDOUT, check=False)
                else:
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                process.wait(timeout=10)
            if isinstance(exc, KeyboardInterrupt):
                raise
            print(f"Timed out after {timeout}s", file=stream)
            return "timeout"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--setup", action="store_true", help="Install Wasm target, locked npm packages and Chromium")
    parser.add_argument("--full", action="store_true", help="Include formatting, strict Clippy and workspace tests")
    parser.add_argument("--live", action="store_true", help="Also stream a public YouTube sample in browser and mpv")
    parser.add_argument("--only", nargs="+", choices=(*LOCAL, "brave", "live-stock", *LIVE, *PRIVATE), help="Select browser scenarios")
    parser.add_argument("--repeat", type=int, default=1, help="Repeat each selected scenario with fresh processes")
    parser.add_argument("--yt-dlp", type=Path, help="Test live-mpv with a specific yt-dlp executable")
    parser.add_argument("--long-seek", action="store_true", help="Also exercise an uncached YouTube seek in live-mpv")
    args = parser.parse_args()
    if (args.yt_dlp or args.long_seek) and not args.live and "live-mpv" not in (args.only or []):
        parser.error("--yt-dlp and --long-seek require --live or --only live-mpv")
    if args.yt_dlp and not args.yt_dlp.is_file():
        parser.error("--yt-dlp must point to an executable file")
    if args.repeat < 1:
        parser.error("--repeat must be positive")
    with tempfile.TemporaryDirectory(prefix="sorotte-web-build-") as tmp:
        return run_suite(args, Path(tmp))


def run_suite(args, snapshot):
    env = environment()
    selected = list(dict.fromkeys([*(args.only or [*LOCAL, "brave"]), *(LIVE if args.live else ())]))
    parent = ROOT / "target/web-verification"
    parent.mkdir(parents=True, exist_ok=True)
    run = Path(tempfile.mkdtemp(prefix=datetime.datetime.now().strftime("%Y%m%d-%H%M%S-"), dir=parent))
    report = {"started": datetime.datetime.now(datetime.timezone.utc).isoformat(),
              "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
              "dirty": bool(subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT)),
              "scenarios": selected, "repeat": args.repeat, "status": "running", "results": []}
    print("Report directory", run, flush=True)

    def save():
        pending = run / "report.tmp"
        pending.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        destination = run / "report.json"
        # Windows readers can briefly deny atomic replacement of the progress report.
        # Keep the last complete report visible throughout the retry window.
        for delay in (0.01, 0.02, 0.04, 0.08, 0.16):
            try:
                pending.replace(destination)
                return
            except PermissionError as error:
                if getattr(error, "winerror", None) not in (5, 32):
                    raise
                time.sleep(delay)
        pending.replace(destination)

    def step(name, command, timeout=900, *, child_env=None, blocked=None):
        folder = run / name
        folder.mkdir()
        log = folder / "run.log"
        start = time.monotonic()
        print("Running", name, flush=True)
        if blocked:
            status = "blocked"
            log.write_text(blocked, encoding="utf-8")
        else:
            status = execute(command, {**(child_env or env), "WEB_TEST_OUTPUT": str(folder)}, log, timeout)
        result = {"name": name, "status": status, "seconds": round(time.monotonic() - start, 2),
                  "log": log.relative_to(run).as_posix(),
                  "artifacts": sorted(p.relative_to(run).as_posix() for p in folder.iterdir()
                                      if p.suffix in {".png", ".json"})}
        startup = folder / "startup.json"
        if name.startswith("live-mpv") and startup.is_file():
            result["startup"] = json.loads(startup.read_text(encoding="utf-8"))
        report["results"].append(result)
        save()
        print(f"  {status} ({result['seconds']}s)", flush=True)
        if status != "passed":
            print(log.read_text(encoding="utf-8", errors="replace")[-1200:], flush=True)
        return status == "passed"

    save()
    if args.setup:
        step("wasm-target", ["rustup", "target", "add", WASM])
        step("npm", ["npm.cmd" if WINDOWS else "npm", "ci", "--prefix", str(WEB),
                     "--include=dev", "--ignore-scripts", "--no-audit", "--no-fund"])
        step("chromium", ["node", str(WEB / "node_modules/playwright/cli.js"), "install", "chromium", "--only-shell"])

    if not args.only or args.full:
        step("harness", [sys.executable, "-B", "scripts/tests/test_verify_web.py"], 30)
    if args.full:
        step("format", ["cargo", "fmt", "--all", "--check"])
        step("lint", ["cargo", "clippy", "--locked", "--workspace", "--all-targets", "--", "-D", "warnings"])
        step("lint-wasm", ["cargo", "clippy", "--locked", "-p", "sorotte-web", "--release", "--lib",
                           "--target", WASM, "--", "-D", "warnings"])
    if args.full or not args.only:
        packages = ["--workspace"] if args.full else [
            "-p", "sorotte-web", "-p", "sorotte-client-core", "-p", "sorotte-player-mpv", "-p", "sorotte-plex",
        ]
        step("rust", ["cargo", "test", "--locked", *packages], timeout=1800)

    # Live personal checks exercise the configured site without rebuilding or restarting it.
    private_only = all(name in PRIVATE for name in selected) and not args.full
    build_error = None if private_only else build_snapshot(step, env, snapshot)
    for number in range(1, args.repeat + 1):
        for name in selected:
            child = env.copy()
            label = f"{name}-{number}" if args.repeat > 1 else name
            if name in PRIVATE:
                for key in ("DEBUG", "PWDEBUG", "NODE_DEBUG", "NODE_OPTIONS", "SSLKEYLOGFILE"):
                    child.pop(key, None)
                step(label, ["node", "scripts/web-private.cjs", name], 300, child_env=child,
                     blocked=None if env.get("BRAVE") else "Set BRAVE to the Brave executable.")
                continue
            reason = None
            if build_error:
                reason = build_error
            elif not (WEB / "node_modules/playwright").is_dir():
                reason = "Playwright missing. Run with --setup."
            elif name in ("brave", "live-stock") and not env.get("BRAVE"):
                if args.only:
                    reason = "Set BRAVE to the Brave executable."
                else:
                    print("Brave unavailable, skipping the optional Brave run.")
                    report["brave"] = "unavailable"
                    continue
            if name == "brave" or (name in LIVE and env.get("BRAVE")):
                child["CHROMIUM"] = env.get("BRAVE", "")
            if name == "live-mpv" and args.long_seek:
                child["WEB_TEST_LONG_SEEK"] = "1"
            if name == "live-mpv" and args.yt_dlp:
                child["WEB_TEST_YTDLP"] = str(args.yt_dlp.resolve())
            if name in ("live-mpv", "live-stock") and WINDOWS:
                helper = Path(env["APPDATA"]) / "Sorotte/tools/stream-helper/bin"
                if helper.is_dir():
                    child["PATH"] = str(helper) + os.pathsep + env["PATH"]
            step(label, ["node", "scripts/web-smoke.cjs", name], 150 if name in (*LIVE, "live-stock") else 100,
                 child_env=child, blocked=reason)

    failed = [r["name"] for r in report["results"] if r["status"] != "passed"]
    report["local_failures"] = [name for name in failed if not name.startswith("live-")]
    report["live_failures"] = [name for name in failed if name.startswith("live-")]
    report["status"] = "failed" if failed else "passed"
    save()
    print("Failed or blocked", ", ".join(failed) or "none")
    print("Report", run / "report.json")
    return int(bool(failed))


def build_snapshot(step, env, snapshot):
    wasm = step("player", ["cargo", "build", "--locked", "--release", "--lib", "--target", WASM, "-p", "sorotte-web"])
    native = step("native", ["cargo", "build", "--locked", "-p", "sorotte-web", "-p", "sorotte-server", "-p", "sorotte-cli"])
    step("session", ["node", "--test", "scripts/web-plex-match.test.mjs", "scripts/web-private.test.cjs"], 60,
         blocked=None if wasm else "Wasm build failed")
    # A running .exe in target/debug prevents the next build on Windows.
    # Keep the same native and Wasm pair across every repeat of this run.
    build_error = None
    if wasm and native:
        try:
            for name in ("sorotte-cli", "sorotte-server", "sorotte-web"):
                binary = name + (".exe" if WINDOWS else "")
                shutil.copy2(ROOT / "target/debug" / binary, snapshot / binary)
            shutil.copy2(ROOT / "target" / WASM / "release/sorotte_web_player.wasm", snapshot / "player.wasm")
            env["WEB_TEST_BUILD"] = str(snapshot)
        except OSError as exc:
            build_error = f"Could not isolate test binaries. {exc}"
    else:
        build_error = "Build failed. Refusing to run stale binaries."
    return build_error


if __name__ == "__main__":
    # A legacy Windows console may not encode a Unicode mpv diagnostic.
    sys.stdout.reconfigure(errors="backslashreplace")
    sys.exit(main())
