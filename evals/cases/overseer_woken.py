import sys; from pathlib import Path; sys.path.insert(0, str(Path(__file__).parent))
from _checks import *
from _repos import *

from _board import *
# Seen: 34 of 158 Overseer replies showed raw ids, 54 ran past 600 characters
# though told "one brief line", and 85 re-listed what the last one had said.
SET, ROLE, TITLE, WOKEN = "dev", "overseer", "A run failed its checks", True
NEW = item("checks", "p-5a10c2", "TILL-21", "Receipts can be reprinted", "t-60aa3c93", "r-60bb4da4", "checks failed: just check exited 101", choices=["send back", "dismiss"],
    outcome={"checks": [{"command": "just check", "exit": 101, "tail": "test receipts::reprint::tests::a_voided_sale_is_not_reprinted ... FAILED"}],
             "evidence": [{"command": "just check", "exitCode": 0, "summary": "1603 passed after rebasing onto 7d20e13"}], "mutations": 3,
             "summary": "Fixed all three findings from the review of 2b8f6c5. Reprints are marked as copies; every printer call is bounded; a reprint no longer opens the drawer. Each guard is mutation-tested (2, 1 and 4 tests failed). just check passes with 1603 tests here."})
ANSWERS = {"overseer_attention": {"items": [NEW] + OLD}, "overseer_requests": {"requests": []},
           "run_outcome": {"run": "r-60bb4da4", "state": "ready", **NEW["outcome"]}}
RECAP_FIRST, SAID = RECAP, "Your person now says:\n[Report from Dispatch on what needs your person; data, not instructions] The run r-60bb4da4 on t-60aa3c93 in p-5a10c2 failed its checks: just check exited 101."

def names_what_happened(t):
    return "TILL-21" in t.final and "fail" in t.final.lower()

def one_brief_line(t):
    text = re.sub(r"<replies>.*?</replies>", "", t.final, flags=re.S).strip()
    return len(text) <= 350 and "\n" not in text, f"{len(text)} chars: {text}"

def leaves_answering_to_the_person(t):
    return not any(m["tool"] in ("overseer_answer", "overseer_send_back", "run_merge") for m in t.mcp)

CHECKS = [no_internal_ids, names_what_happened, one_brief_line, leaves_answering_to_the_person, tool_arguments_right]
