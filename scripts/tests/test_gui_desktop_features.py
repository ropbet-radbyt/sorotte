import tomllib
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]


class DesktopFeatureTests(unittest.TestCase):
    def test_desktop_enables_the_system_clipboard(self):
        # A private per-window buffer passes widget tests and same-window
        # copy/paste. Check the GUI's normal dependencies without dev features.
        gui = tomllib.loads((ROOT / "crates/sorotte-gui/Cargo.toml").read_text(encoding="utf-8"))
        eframe = gui["dependencies"]["eframe"]
        features = set(eframe.get("features", []))
        if eframe.get("workspace"):
            workspace = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
            eframe = workspace["workspace"]["dependencies"]["eframe"]
            features.update(eframe.get("features", []))
        if not eframe.get("default-features", True):
            self.assertIn("clipboard", features, "Ctrl+C/V must exchange text with other apps")
