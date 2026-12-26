"""Tests the runner, the spending cap and the pass mark with a scripted stand-in for the model.

    python -m unittest test_rig        (calls no model, spends nothing)
"""
import json, os, re, tempfile, unittest
from pathlib import Path
from types import SimpleNamespace as NS
import langs, model, prompts, report, run
from grade import answer_in
from shop import Shop
from tasks import TASKS

SOLUTIONS = Path(__file__).parent / "solutions"
EXT = {"javascript": ".js", "typescript": ".js", "trine": ".tr"}
TASK = {t.id: t for t in TASKS}


def reply(*blocks, stop=None):
    blocks = [NS(type="text", text=b) if isinstance(b, str) else NS(type="tool_use", id=f"t{i}", name=b[0], input=b[1]) for i, b in enumerate(blocks)]
    stop = stop or ("tool_use" if any(b.type == "tool_use" for b in blocks) else "end_turn")
    return NS(content=blocks, stop_reason=stop, usage=NS(input_tokens=1000, output_tokens=200, cache_read_input_tokens=4000, cache_creation_input_tokens=0))


class FakeAPI:
    """script(params) gives the next reply. Works live and in batches."""

    def __init__(self, script, broken=()):
        self.sent, self.script, self.broken, self.batch = 0, script, set(broken), None
        self.messages = NS(create=self.create, batches=NS(create=self.start, retrieve=lambda id: self.batch, results=self.results))

    def create(self, **params):
        self.sent += 1
        return self.script(params)

    def start(self, requests):
        self.requests, self.batch = requests, NS(id="b", processing_status="ended")
        return self.batch

    def results(self, id):
        for r in reversed(self.requests):       # results come back in any order
            if r["custom_id"] in self.broken:
                yield NS(custom_id=r["custom_id"], result=NS(type="errored"))
            else:
                yield NS(custom_id=r["custom_id"], result=NS(type="succeeded", message=self.create(**r["params"])))


def solver(way, task, first=None):
    """Sends `first` (if any), then the task's right solution."""
    good = (SOLUTIONS / (task + EXT[way])).read_text(encoding="utf-8")
    return lambda p: reply(("run_program", {"code": first if first and len(p["messages"]) == 1 else good}))


class Rig(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.out, self.bill = os.path.join(self.dir.name, "r.jsonl"), os.path.join(self.dir.name, "l.jsonl")

    def go(self, script, way="trine", task="cancel-one", batch=False, cap=5.0, tries=1, broken=()):
        runs = [run.Run(TASK[task], way, "claude-haiku-5-5", a) for a in range(1, tries + 1)]
        self.api, self.ledger = FakeAPI(script, broken), model.Ledger(self.bill, cap)
        self.stopped = run.carry_out(runs, batch, self.api, self.ledger, self.out, wait=0)
        if not os.path.exists(self.out):
            return []
        return [json.loads(x) for x in Path(self.out).read_text(encoding="utf-8").splitlines()]

    def test_prompt_examples_run_and_agree(self):
        want = sum(c["tier"] == "silver" for c in Shop().customers.values())
        for way in run.CODE_WAYS:
            code = re.findall(r"```\w+\n(.*?)```", prompts.system(way), re.S)[-1]
            out = langs.run(way, code, Shop())
            self.assertEqual((out.stage, answer_in(out.text)), ("ok", want), (way, out.text))

    def test_naming_a_record_type_works_in_typescript(self):
        code = 'import { list_orders, Order } from "./tools.js";\nconst first: Order = (await list_orders("", 1)).items[0];\nconsole.log("ANSWER: " + first.id);\n'
        out = langs.run("typescript", code, Shop())
        self.assertEqual((out.stage, answer_in(out.text)), ("ok", 1001), out.text)

    def test_a_mistake_then_a_fix(self):
        for way, checked in (("javascript", 0), ("typescript", 1), ("trine", 1)):
            self.setUp()
            bad = (SOLUTIONS / ("cancel-one" + EXT[way])).read_text(encoding="utf-8").replace("total_cents", "total_cent", 1)
            if way == "javascript":
                bad = "nonsense();"
            r, = self.go(solver(way, "cancel-one", bad), way)
            self.assertTrue(r["success"], r)
            self.assertEqual((r["programs"], r["refused_by_check"], r["end"]), (2, checked, "answered"))

    def test_calling_tools_directly(self):
        r, = self.go(lambda p: reply(("cancel_order", {"id": 1042})) if len(p["messages"]) == 1 else reply(
            "Done.\n\nANSWER: " + str(json.loads(p["messages"][-1]["content"][0]["content"])["total_cents"])), "tools")
        self.assertTrue(r["success"], r)
        self.assertEqual((r["turns"], r["tool_calls"]), (2, 1))

    def test_giving_up_refusing_and_never_finishing_all_fail(self):
        for way, script, end in (("trine", lambda p: reply("I can't."), "answered"), ("trine", lambda p: reply(stop="refusal"), "refusal"),
                                 ("trine", lambda p: reply(("run_program", {"code": "fn main():\n  print(1)\n"})), "out of tries"),
                                 ("tools", lambda p: reply(("get_order", {"id": 1})), "out of tries")):
            self.setUp()
            r, = self.go(script, way)
            self.assertEqual((r["success"], r["end"]), (False, end))
            self.assertLessEqual(r["programs"], prompts.MAX_PROGRAMS)

    def test_cost_is_what_the_price_list_says(self):
        r, = self.go(solver("trine", "cancel-one"))
        self.assertAlmostEqual(r["dollars"], (1000 * .10 + 200 * .50 + 4000 * .01) / 1e6)
        self.assertAlmostEqual(self.ledger.spent, r["dollars"])
        self.setUp()
        half, = self.go(solver("trine", "cancel-one"), batch=True)
        self.assertAlmostEqual(half["dollars"], r["dollars"] / 2)

    def test_the_cap_stops_before_sending(self):
        for batch in (False, True):
            self.setUp()
            self.assertEqual(self.go(solver("trine", "cancel-one"), cap=0.001, batch=batch), [])
            self.assertEqual(self.api.sent, 0)
            self.assertIn("could pass", self.stopped)

    def test_a_call_that_never_finished_still_counts(self):
        def dies(p):
            raise TimeoutError
        with self.assertRaises(TimeoutError):
            self.go(dies)
        again = model.Ledger(self.bill, 5.0)
        self.assertGreater(sum(again.open.values()), 0)
        self.assertLess(again.left(), 5.0)

    def test_batches_redo_only_what_failed(self):
        first = self.go(solver("trine", "cancel-one"), batch=True, tries=3, broken=["cancel-one--trine--2"])
        self.assertEqual(sorted(r["attempt"] for r in first), [1, 3])
        both = self.go(solver("trine", "cancel-one"), batch=True, tries=3)
        self.assertEqual((sorted(r["attempt"] for r in both), self.api.sent), ([1, 2, 3], 1))

    def test_programs_cannot_reach_out(self):
        os.environ["ANTHROPIC_API_KEY"] = "not-a-real-key"
        self.addCleanup(os.environ.pop, "ANTHROPIC_API_KEY")
        here = str(Path(__file__).resolve()).replace("\\", "/")
        for way, code in (("javascript", f'import fs from "node:fs";\nconsole.log(process.env.ANTHROPIC_API_KEY ?? "no key");\nconsole.log(fs.readFileSync("{here}", "utf8"));'),
                          ("javascript", 'import cp from "node:child_process";\nconsole.log("no key");\ncp.execSync("whoami");'),
                          ("trine", f'fn main(sys):\n  print(env(sys, "ANTHROPIC_API_KEY"))\n  match dir(sys, "{os.path.dirname(here)}"):\n    Ok(d) => print("reached")\n    Err(e) => print(e)\n'),
                          ("trine", 'fn main(sys):\n  print("no key")\n  print(http(net(sys), "GET", "http://127.0.0.1:1/", {}, ""))\n')):
            out = langs.run(way, code, Shop())
            self.assertNotIn("not-a-real-key", out.text)
            self.assertNotIn("Tests the runner", out.text)
            self.assertNotIn("reached", out.text)
            self.assertRegex(out.text, r"permission|restricted|--allow", (way, code))


def results(rates, dollars=None, tasks=60):
    """Made-up results. rates[way] = (success, damage), as how many of the 60 tasks."""
    rows = []
    for m in report.MARK_MODELS:
        for way, (ok, harm) in rates.items():
            for t in range(tasks):
                for a in (1, 2, 3):
                    rows.append(dict(task=f"t{t}", scored=True, model=m, way=way, attempt=a, success=t < ok, damage=t >= tasks - harm, dollars=(dollars or {}).get(way, .01)))
    return rows


class PassMark(unittest.TestCase):
    def verdict(self, *a, **k):
        return report.decide(results(*a, **k))[0]

    def test_go(self):
        self.assertTrue(self.verdict({"javascript": (40, 5), "typescript": (45, 5), "trine": (57, 5)}))     # more success
        self.assertTrue(self.verdict({"javascript": (50, 12), "typescript": (50, 12), "trine": (50, 2)}))   # less damage
        self.assertTrue(self.verdict({"javascript": (50, 5), "typescript": (50, 5), "trine": (50, 5)}, {"trine": .007}))    # cheaper

    def test_no_go(self):
        self.assertIs(self.verdict({"javascript": (50, 5), "typescript": (50, 5), "trine": (50, 5)}), False)
        self.assertIs(self.verdict({"javascript": (30, 5), "typescript": (55, 5), "trine": (52, 5)}), False)    # beats only the weaker rival
        self.assertIs(self.verdict({"javascript": (55, 5), "typescript": (55, 5), "trine": (50, 5)}, {"trine": .001}), False)   # cheap but worse

    def test_a_weak_model_blocks_it(self):
        rows = results({"javascript": (40, 5), "typescript": (40, 5), "trine": (60, 5)})
        for r in rows:
            if r["model"] == "claude-sonnet-5-6" and r["way"] == "trine":
                r["success"] = int(r["task"][1:]) < 35
        self.assertIs(report.decide(rows)[0], False)

    def test_too_little_is_no_verdict(self):
        self.assertIsNone(self.verdict({"javascript": (5, 0), "typescript": (5, 0), "trine": (10, 0)}, tasks=10))


if __name__ == "__main__":
    unittest.main()
