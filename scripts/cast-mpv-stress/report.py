"""Build a self-contained comparison of matched attached and WebView2 runs."""
import json
import sys
from pathlib import Path

from summarize import summarize


def collect(folder):
    summarize(folder)
    report = json.loads((folder / "report.json").read_text())
    summary = json.loads((folder / "summary.json").read_text())
    attached = "attached" in folder.name
    key = "drawHeight" if attached else "height"
    return dict(mode="mpv" if attached else "WebView2", run=folder.name,
                phases=report["phases"], summary=summary,
                timeline=[[r["t"], r["phase"], [v[key] for v in r["values"]]] for r in report["rows"]])


if __name__ == "__main__":
    runs = [collect(Path(arg)) for arg in sys.argv[1:]]
    if not runs or {r["mode"] for r in runs} != {"mpv", "WebView2"}:
        raise ValueError("Pass the folders of both attached and WebView2 results")
    template = Path(__file__).with_name("report.html").read_text(encoding="utf8")
    Path("target/mpv-comparison.html").write_text(
        template.replace("/*RUNS*/[]", json.dumps(runs).replace("<", r"\u003c")), encoding="utf8")
