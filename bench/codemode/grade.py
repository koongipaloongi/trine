"""Grades a finished run exactly: the shop's final data and the answer. No model is involved."""
import json, re
from dataclasses import dataclass


@dataclass
class Grade:
    success: bool
    damage: bool        # something ended up neither as it was nor as it should be
    why: str


def answer_in(text):
    """The value on the last `ANSWER:` line, or None if there isn't a readable one."""
    found = re.findall(r"^\W*ANSWER:\W{0,2}?\s*(.+?)\s*$", text, re.M)
    if not found:
        return None
    raw = found[-1].strip("*` ")
    try:
        return json.loads(raw)
    except ValueError:
        return raw


def grade(task, shop, text):
    before = task.shop().state()
    want = task.shop().state()
    answer = task.oracle(want)
    got = shop.state()
    missed, harmed = [], []
    for table in want:
        for key in before[table]:
            was, should, now = (s[table].get(key) for s in (before, want, got))
            if now != should:
                (missed if now == was else harmed).append(f"{table}/{key}")
    given = answer_in(text)
    right = type(given) is type(answer) and given == answer
    why = "; ".join(filter(None, [
        f"not done: {', '.join(missed[:5])}" if missed else "",
        f"wrongly changed: {', '.join(harmed[:5])}" if harmed else "",
        "" if right else f"answered {given!r}, not {answer!r}"]))
    return Grade(not why, bool(harmed), why)
