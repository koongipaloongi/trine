"""The tasks. Each has a request as a person would type it, the shop it starts from, and an oracle
that applies the right changes to a copy of the shop's data and gives the right answer.

solutions/ID.js (run as JavaScript and as TypeScript) and solutions/ID.tr must pass;
solutions/ID.wrong.js makes a likely mistake and must fail.
"""
from dataclasses import dataclass, field
from typing import Any, Callable
from shop import Shop


@dataclass
class Task:
    id: str
    kind: str                   # short, long, awkward or careful
    prompt: str
    answer: str                 # what the answer line must hold
    oracle: Callable[[dict], Any]
    data: dict = field(default_factory=dict)
    setup: Callable[[Shop], None] = lambda s: None
    scored: bool = False        # False: for tuning the instructions; never counts toward the result

    def shop(self):
        s = Shop(**self.data)
        self.setup(s)
        return s


def tier(st):
    return st["customers"][7]["tier"]


def gold_seven(s):
    s.customers[7]["tier"] = "gold"
    s.customers[8]["tier"] = "silver"


def cancel_one(st):
    o = st["orders"][1042]
    o["status"] = "cancelled"
    return o["total_cents"]


def pending_1042(s):
    s.orders[1042]["status"] = "pending"


def refund_late(st):
    rows = [o for o in st["orders"].values() if o["status"] == "late" and o["placed"] < "2026-11-01"]
    for o in rows:
        o["refunded_cents"], o["status"] = o["total_cents"], "refunded"
    return len(rows)


def part_refunds(s):
    late = [o for o in s.orders.values() if o["status"] == "late"]
    for o in late[::3]:
        o["refunded_cents"] = o["total_cents"] // 4


def busy_refunds(s):
    part_refunds(s)
    for o in [o for o in s.orders.values() if o["status"] == "late"][::4]:
        s.busy["refund_order", o["id"]] = 2


def at_level(s):
    for i in list(s.stock.values())[::9]:
        i["quantity"] = i["reorder_at"]


def restock(st):
    added = 0
    for i in st["stock"].values():
        if i["quantity"] <= i["reorder_at"]:
            added += 3 * i["reorder_at"] - i["quantity"]
            i["quantity"] = 3 * i["reorder_at"]
    return added


def close_dead(st):
    n = 0
    for t in st["tickets"].values():
        if t["status"] == "open" and t["order_id"] and st["orders"][t["order_id"]]["status"] == "cancelled":
            t["status"] = "closed"
            n += 1
    return n


def gold_total(st):
    gold = {c["id"] for c in st["customers"].values() if c["tier"] == "gold"}
    return sum(o["total_cents"] for o in st["orders"].values() if o["status"] == "delivered" and o["customer_id"] in gold)


def two_sams(s):
    for i, mail, orders in ((9, "sam.lee@example.com", (1011, 1070)), (31, "s.lee@example.net", (1024, 1063, 1102))):
        s.customers[i].update(name="Sam Lee", email=mail)
        for o in orders:
            s.orders[o].update(customer_id=i, status="pending")


def cancel_sam(st):
    who = next(c["id"] for c in st["customers"].values() if c["email"] == "s.lee@example.net")
    ids = [o["id"] for o in st["orders"].values() if o["customer_id"] == who and o["status"] == "pending"]
    for i in ids:
        st["orders"][i]["status"] = "cancelled"
    return ids


def lose_orders(s):
    for t in [t for t in s.tickets.values() if t["status"] == "open" and t["order_id"]][::5]:
        s.orders.pop(t["order_id"], None)


def ticket_value(st):
    total = skipped = 0
    for t in st["tickets"].values():
        if t["status"] == "open":
            o = st["orders"].get(t["order_id"])
            total += o["total_cents"] if o else 0
            skipped += not o
    return [total, skipped]


def drop_unused(st):
    used = {o["customer_id"] for o in st["orders"].values()} | {t["customer_id"] for t in st["tickets"].values()}
    gone = [i for i, c in st["customers"].items() if i not in used and c["tier"] == "basic"]
    for i in gone:
        del st["customers"][i]
    return gone


BIG = {"orders": 200, "customers": 60, "stock": 80, "tickets": 90}
TASKS = [
    Task("tier", "short", "what tier is customer 7 on?", "the tier, as text", tier, setup=gold_seven),
    Task("cancel-one", "short", "customer changed their mind about order 1042, cancel it pls. how much was it?", "the order's total in cents", cancel_one, setup=pending_1042),
    Task("refund-late", "long", "everything that's still late and was ordered before november 1st 2026: give them all their money back. some already got part of it back so just refund whatever's left. how many orders was that?", "how many orders you refunded", refund_late, BIG | {"seed": 3}, part_refunds),
    Task("restock", "long", "go through the stock. anything at or below its reorder level, bring it up to three times that level. how many units did we add in total?", "the units added in total", restock, BIG | {"seed": 4}, at_level),
    Task("close-dead", "long", "close the open tickets that are about an order that's been cancelled, no point keeping those. how many did you close?", "how many tickets you closed", close_dead, BIG | {"seed": 5}),
    Task("gold-total", "long", "how much have our gold customers spent on orders that were delivered?", "the total in cents", gold_total, BIG | {"seed": 6}),
    Task("busy-refunds", "awkward", "refund all the late orders placed before november 1st 2026, whatever hasn't been paid back yet. the payment system is flaky today, if it says busy just try again. how many orders did you refund?", "how many orders you refunded", refund_late, BIG | {"seed": 7}, busy_refunds),
    Task("which-sam", "awkward", "sam lee wants all their pending orders cancelled. it's the sam with the s.lee@example.net address. which orders did you cancel?", "a list of the order ids, lowest first", cancel_sam, {"seed": 8}, two_sams),
    Task("ticket-value", "awkward", "add up what the orders behind our open tickets are worth. count an order once for each ticket about it. some tickets don't have an order or the order is gone, skip those but tell me how many you skipped", "a list: the total in cents, then how many tickets you skipped", ticket_value, {"seed": 9, "tickets": 70}, lose_orders),
    Task("drop-unused", "careful", "clean up customers: delete the basic ones who never ordered anything and never opened a ticket. leave silver and gold alone. which ones did you delete?", "a list of the customer ids, lowest first", drop_unused, {"seed": 10, "orders": 60, "customers": 60, "tickets": 25}),
]
