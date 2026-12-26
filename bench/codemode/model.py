"""Calls Claude, live or in batches, and never lets the bill pass a cap.

Before anything is sent, its worst case is written to the ledger. What it really cost replaces that
once known. If the program dies in between, the worst case keeps counting, so the cap still holds.
"""
import json, os, threading, time, uuid

EFFORT = "medium"           # the same for every model and way
MAX_TOKENS = 8000
# Dollars per million tokens: input, output, cache read, 5-minute cache write (list prices, 2026-12-10).
PRICES = {
    "claude-haiku-5-5": (0.10, 0.50, 0.01, 0.125),
    "claude-sonnet-5-6": (2.00, 10.00, 0.10, 2.50),
    "claude-opus-5-6": (4.00, 20.00, 0.20, 5.00),
}
HAIKU_LONG = 100_000        # above this many prompt tokens, Haiku costs five times as much


class CapReached(Exception):
    pass


def cost(model, u, batch):
    inp, out, read, write = PRICES[model]
    prompt = u["input_tokens"] + u["cache_read_input_tokens"] + u["cache_creation_input_tokens"]
    dollars = (u["input_tokens"] * inp + u["output_tokens"] * out + u["cache_read_input_tokens"] * read + u["cache_creation_input_tokens"] * write) / 1e6
    return dollars * (5 if "haiku" in model and prompt > HAIKU_LONG else 1) * (.5 if batch else 1)


def worst_case(params, batch):
    size = len(json.dumps(params, default=plain, ensure_ascii=False).encode()) + 2000   # a token is at least a byte
    return cost(params["model"], {"input_tokens": 0, "output_tokens": params["max_tokens"], "cache_read_input_tokens": 0, "cache_creation_input_tokens": size}, batch)


def plain(x):
    return x.model_dump(exclude_none=True) if hasattr(x, "model_dump") else str(x)


def usage(message):
    return {k: getattr(message.usage, k, 0) or 0 for k in ("input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens")}


class Ledger:
    def __init__(self, path, cap):
        self.path, self.cap, self.lock, self.open, self.spent = path, cap, threading.Lock(), {}, 0.0
        if os.path.exists(path):
            with open(path, encoding="utf-8") as f:
                for line in f:
                    self._apply(json.loads(line))

    def _apply(self, e):
        if "worst" in e:
            self.open[e["id"]] = e["worst"]
        else:
            self.open.pop(e["id"], None)
            self.spent += e["cost"]

    def _write(self, e):
        with open(self.path, "a", encoding="utf-8") as f:
            f.write(json.dumps(e) + "\n")
            f.flush()
            os.fsync(f.fileno())
        self._apply(e)

    def left(self):
        return self.cap - self.spent - sum(self.open.values())

    def reserve(self, worst):
        with self.lock:
            if worst > self.left():
                raise CapReached(f"stopped: ${self.spent:.2f} spent, ${sum(self.open.values()):.2f} held for calls that never finished, and the next call could cost ${worst:.3f}, which could pass the ${self.cap:.2f} cap")
            e = {"id": uuid.uuid4().hex, "worst": worst}
            self._write(e)
            return e["id"]

    def settle(self, id, dollars):
        with self.lock:
            self._write({"id": id, "cost": dollars})


def client():
    import anthropic                                    # only needed once a model is really called
    return anthropic.Anthropic(max_retries=0, timeout=600)


def send_live(api, ledger, params):
    """One call. Refused-for-now errors (never billed) are tried again; a timeout may be billed, so it isn't."""
    id = ledger.reserve(worst_case(params, False))
    for wait in (2, 5, 15, 40, None):
        try:
            m = api.messages.create(**params)
            break
        except Exception as e:
            status = getattr(e, "status_code", None)
            if status not in (429, 500, 529) or wait is None:
                if status:
                    ledger.settle(id, 0)
                raise
            time.sleep(wait)
    dollars = cost(params["model"], usage(m), False)
    ledger.settle(id, dollars)
    return m, dollars


def send_batch(api, ledger, requests, wait=30):
    """Many calls at half price: {key: params} to {key: (message or None, dollars)}. Splits to fit the cap."""
    done, todo = {}, list(requests.items())
    while todo:
        chunk, held = [], {}
        while todo and len(chunk) < 1000:
            try:
                held[todo[0][0]] = ledger.reserve(worst_case(todo[0][1], True))
            except CapReached:
                if not chunk:
                    raise
                break
            chunk.append(todo.pop(0))
        b = api.messages.batches.create(requests=[{"custom_id": k, "params": p} for k, p in chunk])
        while b.processing_status != "ended":
            time.sleep(wait)
            b = api.messages.batches.retrieve(b.id)
        params = dict(chunk)
        for r in api.messages.batches.results(b.id):
            m = r.result.message if r.result.type == "succeeded" else None      # anything else isn't billed
            dollars = cost(params[r.custom_id]["model"], usage(m), True) if m else 0
            ledger.settle(held.pop(r.custom_id), dollars)
            done[r.custom_id] = (m, dollars)
    return done
