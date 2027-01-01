"""The practice apps must write screens the way the app does (see the Rust test of the same screen)."""

import random
import re
import unittest
from pathlib import Path

from driver_data import SYSTEM, TRAIN_FAMILIES, VAL_FAMILIES, W, generate, screen_text

RIL_RS = Path(__file__).resolve().parents[2] / "crates" / "buadive-providers" / "src" / "parsing" / "ril.rs"


class DriverData(unittest.TestCase):
    def test_system_prompt_matches_the_app(self):
        source = RIL_RS.read_text(encoding="utf-8")
        literal = re.search(r'DIVE_DRIVER_SYSTEM: &str = "((?:[^"\\]|\\.)*)";', source, re.S).group(1)
        # A backslash before a newline joins the lines and drops the next line's indent.
        literal = re.sub(r"\\\r?\n\s*", "", literal)
        self.assertEqual(literal.replace("\\n", "\n").replace('\\"', '"'), SYSTEM)

    def test_screen_matches_the_app(self):
        widgets = [
            ("e3", W("text", "Flight search")),
            ("e4", W("edit", "From", value="Lahore")),
            ("e5", W("edit", "To", focus=True)),
            ("e6", W("combo", "Passengers", value="1", state="collapsed")),
            ("e7", W("chk", "Direct flights only", state="unchecked")),
            ("e8", W("btn", "Find flights")),
            ("e9", W("btn", "Not now", layer="dialog", dlg="Enable notifications?")),
        ]
        self.assertEqual(
            screen_text("Flights", "chrome.exe", widgets),
            'WIN: "Flights" (chrome.exe)\n'
            '[dialog] e9 btn "Not now" dlg="Enable notifications?"\n'
            'e3 text "Flight search"\n'
            'e4 edit "From" val="Lahore"\n'
            'e5 edit "To" *FOCUS*\n'
            'e6 combo "Passengers" val="1" (collapsed)\n'
            'e7 chk "Direct flights only" (unchecked)\n'
            'e8 btn "Find flights"\n',
        )

    def test_every_answer_names_a_control_on_its_screen(self):
        for families in (TRAIN_FAMILIES, VAL_FAMILIES):
            for row in generate(random.Random(3), families, 200):
                screen = row["user"].split("SCREEN:\n", 1)[1]
                ids = {part.split()[0] for part in screen.replace("[menu] ", "").replace("[dialog] ", "").splitlines()[1:]}
                for atom in row["target"].strip("«»").split(">"):
                    verb, _, arg = atom.partition("!")
                    if verb in ("click", "toggle", "select"):
                        self.assertIn(arg, ids, row["target"])
                    if verb == "confirm":
                        self.assertIn(arg.split(",", 1)[1], ids, row["target"])


if __name__ == "__main__":
    unittest.main()
