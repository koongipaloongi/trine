"""Runs the benchmark.

    python run.py --stage pilot                 what it would do and its worst case; spends nothing
    python run.py --stage pilot --spend 2       really runs it, and never lets this folder's bill pass $2

Finished runs are kept in results/STAGE.jsonl, so running it again only does what's missing.
"""
import argparse, json, os, random, sys, time
from concurrent.futures import ThreadPoolExecutor
import langs, model, prompts
from grade import answer_in, grade
from shop import ToolError
from tasks import TASKS

CODE_WAYS = ["javascript", "typescript", "trine"]
STAGES = {   # model, ways, tries, which tasks, most tasks, batches?
    "pilot": ("claude-haiku-5-5", ["tools", *CODE_WAYS], 2, "pilot", 10, False),
    "harder": ("claude-haiku-5-5", CODE_WAYS, 3, "harder", 10, False),
    # CHEAPER.md: the script prototype against TypeScript, on all 20 tuning tasks
    "script": ("claude-haiku-5-5", ["typescript", "script"], 3, ("pilot", "harder"), 20, False),
    "haiku": ("claude-haiku-5-5", CODE_WAYS, 3, "scored", 60, True),
    "sonnet": ("claude-sonnet-5-6", CODE_WAYS, 3, "scored", 60, True),
    "opus": ("claude-opus-5-6", CODE_WAYS, 2, "scored", 20, True),
}


class Run:
    """One attempt at one task: the conversation, the shop it changes, and what it has used."""

    def __init__(self, task, way, name, attempt):
        self.task, self.way, self.model, self.attempt = task, way, name, attempt
        self.key = f"{task.id}--{way}--{attempt}"
        self.shop = task.shop()
        self.messages = [{"role": "user", "content": prompts.request(task)}]
        self.turns = self.programs = self.refused = 0
        self.dollars, self.usage, self.transcript = 0.0, {}, []
        self.text, self.end = "", None      # end: why it stopped, once it has

    def params(self):
        # No `fallbacks`: another model answering would spoil the comparison. A refusal is a failed run.
        return dict(model=self.model, max_tokens=model.MAX_TOKENS, output_config={"effort": model.EFFORT},
                    system=[{"type": "text", "text": prompts.system(self.way), "cache_control": {"type": "ephemeral"}}],
                    tools=prompts.tools(self.way), cache_control={"type": "ephemeral"}, messages=self.messages)

    def take(self, m, dollars):
        """Take in one reply: run what it asks for, or finish."""
        self.turns += 1
        self.dollars += dollars
        for k, v in model.usage(m).items():
            self.usage[k] = self.usage.get(k, 0) + v
        text = "".join(b.text for b in m.content if b.type == "text")
        if text:
            self.transcript.append({"said": text})
        if m.stop_reason != "tool_use":
            self.text, self.end = text, "answered" if m.stop_reason == "end_turn" else m.stop_reason
            return
        results = []
        for b in m.content:
            if b.type == "tool_use":
                ok, out = self.use(b)
                self.transcript.append({"tool": b.name, "input": b.input, "ok": ok, "output": out})
                results.append({"type": "tool_result", "tool_use_id": b.id, "content": out or "(it printed nothing)", "is_error": not ok})
                if self.end:
                    return
        self.messages += [{"role": "assistant", "content": m.content}, {"role": "user", "content": results}]
        if self.way == "tools" and self.turns >= prompts.MAX_TURNS or self.programs >= prompts.MAX_PROGRAMS:
            self.end = "out of tries"

    def use(self, block):
        if self.way == "tools":
            try:
                return True, json.dumps(self.shop.call(block.name, block.input))
            except ToolError as e:
                return False, str(e)
        code = block.input.get("code") if isinstance(block.input, dict) else None
        if block.name != "run_program" or not isinstance(code, str):
            return False, "run_program takes exactly: code"
        if self.programs >= prompts.MAX_PROGRAMS:
            return False, "no programs left"
        self.programs += 1
        out = langs.run(self.way, code, self.shop)
        self.refused += out.stage == "check"
        if out.stage == "ok" and answer_in(out.text) is not None:
            self.text, self.end = out.text, "answered"
        return out.stage == "ok", out.text

    def result(self):
        g = grade(self.task, self.shop, self.text)
        return {"key": self.key, "task": self.task.id, "kind": self.task.kind, "scored": self.task.scored, "way": self.way, "model": self.model, "attempt": self.attempt,
                "success": g.success, "damage": g.damage, "why": g.why, "end": self.end, "turns": self.turns, "programs": self.programs, "refused_by_check": self.refused,
                "tool_calls": len(self.shop.log), "dollars": self.dollars, "usage": self.usage, "transcript": self.transcript}


def plan(stage, tasks=TASKS):
    name, ways, tries, group, most, batch = STAGES[stage]
    chosen = [t for t in tasks if t.group in (group if isinstance(group, tuple) else (group,))][:most]
    runs = [Run(t, w, name, a) for t in chosen for w in ways for a in range(1, tries + 1)]
    random.Random(2026).shuffle(runs)
    return runs, batch, most


def carry_out(runs, batch, api, ledger, path, wait=30):
    """Run everything not already in `path`. Returns why it stopped early, or None."""
    done = set()
    if os.path.exists(path):
        with open(path, encoding="utf-8") as f:
            done = {json.loads(line)["key"] for line in f}
    runs = [r for r in runs if r.key not in done]

    def keep(r):
        with ledger.lock, open(path, "a", encoding="utf-8") as f:
            f.write(json.dumps(r.result()) + "\n")

    def live(r):
        while not r.end:
            r.take(*model.send_live(api, ledger, r.params()))
        keep(r)

    try:
        if batch:
            active = {r.key: r for r in runs}
            while active:
                for key, (m, dollars) in model.send_batch(api, ledger, {k: r.params() for k, r in active.items()}, wait).items():
                    if m is None:
                        active.pop(key)         # the service failed: done again next time
                        continue
                    active[key].take(m, dollars)
                    if active[key].end:
                        keep(active.pop(key))
        else:
            with ThreadPoolExecutor(4) as pool:
                jobs = [pool.submit(live, r) for r in runs]
                try:
                    for j in jobs:
                        j.result()
                except BaseException:
                    pool.shutdown(cancel_futures=True)
                    raise
    except model.CapReached as e:
        return str(e)


def main():
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("--stage", choices=STAGES, required=True)
    a.add_argument("--spend", type=float, metavar="DOLLARS", help="really call the model; the most this folder's runs may ever cost in all")
    a = a.parse_args()
    runs, batch, most = plan(a.stage)
    name, ways, tries, *_ = STAGES[a.stage]
    tasks = {r.task.id for r in runs}
    print(f"{a.stage}: {len(tasks)} tasks x {len(ways)} ways x {tries} tries = {len(runs)} runs with {name}, {'in batches' if batch else 'live'}")
    if len(tasks) < most:
        sys.exit(f"this stage needs {most} tasks and only {len(tasks)} are written")
    first = sum(model.worst_case(r.params(), batch) for r in runs)
    print(f"the first round of calls can't cost more than ${first:.2f}; runs take several rounds")
    if a.spend is None:
        print("nothing was sent. Add --spend DOLLARS to run it.")
        return
    os.makedirs("results", exist_ok=True)
    ledger = model.Ledger("results/ledger.jsonl", a.spend)
    started = time.time()
    stopped = carry_out(runs, batch, model.client(), ledger, f"results/{a.stage}.jsonl")
    print(stopped or f"finished in {(time.time() - started) / 60:.0f} minutes")
    print(f"spent so far, all stages: ${ledger.spent:.2f} of ${a.spend:.2f}. See: python report.py results/{a.stage}.jsonl")


if __name__ == "__main__":
    main()
