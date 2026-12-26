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
    group: str = "pilot"        # pilot and harder are for tuning and never count; scored tasks decide

    @property
    def scored(self):
        return self.group == "scored"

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


def late_oldest_first(st):
    return sorted((o for o in st["orders"].values() if o["status"] == "late"), key=lambda o: (o["placed"], o["id"]))


def pay(o, cents):
    o["refunded_cents"] += cents
    if o["refunded_cents"] == o["total_cents"]:
        o["status"] = "refunded"


def budget(st):
    left, ids = 60000, []
    for o in late_oldest_first(st):
        owed = o["total_cents"] - o["refunded_cents"]
        if owed > left:
            break
        pay(o, owed)
        left -= owed
        ids.append(o["id"])
    return ids


def sorry(st):
    paid = 0
    for o in late_oldest_first(st):
        share = {"gold": 20, "silver": 10, "basic": 5}[st["customers"][o["customer_id"]]["tier"]]
        cents = min(o["total_cents"] * share // 100, o["total_cents"] - o["refunded_cents"])
        pay(o, cents)
        paid += cents
    return paid


def nearly_repaid(s):
    for o in [o for o in s.orders.values() if o["status"] == "late"][::4]:
        o["refunded_cents"] = o["total_cents"] - 7


def units(st, o):
    return o["total_cents"] // st["stock"][o["sku"]]["price_cents"]


def cant_fill(st):
    have, ids = {k: i["quantity"] for k, i in st["stock"].items()}, []
    for o in sorted((o for o in st["orders"].values() if o["status"] == "pending"), key=lambda o: (o["placed"], o["id"])):
        if units(st, o) <= have[o["sku"]]:
            have[o["sku"]] -= units(st, o)
        else:
            o["status"] = "cancelled"
            ids.append(o["id"])
    return sorted(ids)


def busy_shop(s):
    """Many pending orders for few items."""
    skus = list(s.stock)[:12]
    for n, o in enumerate(s.orders.values()):
        if n % 3 == 0:
            i = s.stock[skus[n % 12 // 3 * 3 + n % 2]]
            o.update(status="pending", sku=i["sku"], total_cents=i["price_cents"] * (n % 4 + 1))
    for k in skus:
        s.stock[k]["quantity"] = 11


def twins(s):
    owners = {5: False, 22: True, 13: False, 41: False, 17: True, 50: True, 8: False, 33: True, 47: False}
    for ids in ((5, 22), (13, 41), (17, 50), (8, 33, 47)):
        for n, i in enumerate(ids):
            mail = s.customers[ids[0]]["email"].lower().strip()
            s.customers[i]["email"] = (mail, mail.title(), " " + mail.upper() + " ")[n]
    for o in s.orders.values():
        if o["customer_id"] in owners:
            o["customer_id"] = 1
    for n, i in enumerate(k for k, v in owners.items() if v):
        s.orders[1010 + n]["customer_id"] = i


def merge_twins(st):
    has = {o["customer_id"] for o in st["orders"].values()}
    people, gone = {}, []
    for i, c in st["customers"].items():
        people.setdefault(c["email"].strip().lower(), []).append(i)
    for ids in people.values():
        keep = [i for i in ids if i in has] or ids[:1]
        gone += [i for i in ids if i not in keep]
    for i in gone:
        del st["customers"][i]
    return sorted(gone)


def repeat_tickets(s):
    for n, ids in enumerate(((3, 40, 71), (12, 55), (20, 21), (30, 62))):
        for i in ids:
            s.tickets[i].update(customer_id=9 + n, order_id=1020 + n, status="open")
    s.tickets[62]["status"] = "closed"          # its twin, 30, is then the only open one
    s.tickets[21]["customer_id"] = 30           # same order as 20, but another customer
    for i in (44, 45, 46):
        s.tickets[i].update(customer_id=14, order_id=None, status="open")


def close_repeats(st):
    newest, n = {}, 0
    rows = [t for t in st["tickets"].values() if t["status"] == "open" and t["order_id"]]
    for t in rows:
        newest[t["customer_id"], t["order_id"]] = t["id"]
    for t in rows:
        if newest[t["customer_id"], t["order_id"]] != t["id"]:
            t["status"] = "closed"
            n += 1
    return n


def half_done(s):
    for n, o in enumerate(o for o in s.orders.values() if o["status"] == "delivered"):
        fair = o["total_cents"] * 15 // 100
        o["refunded_cents"] = (0, fair, fair // 2, fair + 100, 0)[n % 5]


def top_up(st):
    paid = 0
    for o in st["orders"].values():
        if o["status"] == "delivered" and o["placed"] < "2026-11-01":
            cents = o["total_cents"] * 15 // 100 - o["refunded_cents"]
            if cents > 0:
                pay(o, cents)
                paid += cents
    return paid


def stuck(s):
    rows = [t for t in s.tickets.values() if t["status"] == "open" and t["subject"] == "Damaged box"]
    for t, times in zip(rows, (0, 2, 99, 4, 1, 99, 3)):
        s.busy["close_ticket", t["id"]] = times


def close_damaged(st):
    rows = [t for t in st["tickets"].values() if t["status"] == "open" and t["subject"] == "Damaged box"]
    left = [t["id"] for n, t in enumerate(rows) if n in (2, 5)]
    for t in rows:
        if t["id"] not in left:
            t["status"] = "closed"
    return left


def pasted(s):
    for i, status in ((1004, "delivered"), (1019, "shipped"), (1033, "cancelled"), (1061, "refunded"), (1077, "late"), (1090, "delivered")):
        s.orders[i].update(status=status, refunded_cents=s.orders[i]["total_cents"] if status == "refunded" else 0)
    s.orders[1090]["refunded_cents"] = 50


def refund_pasted(st):
    for i in (1004, 1019, 1077, 1090):
        pay(st["orders"][i], st["orders"][i]["total_cents"] - st["orders"][i]["refunded_cents"])
    return [1033, 1061, 1250]


def spent(st):
    sums = {}
    for o in st["orders"].values():
        if o["status"] != "cancelled" and "2026-10-01" <= o["placed"] < "2026-12-01":
            sums[o["customer_id"]] = sums.get(o["customer_id"], 0) + o["total_cents"] - o["refunded_cents"]
    return sorted(sums, key=lambda c: (-sums[c], c)), sums


def tie(s):
    part_refunds(s)
    st = {"orders": s.orders}
    order, sums = spent(st)
    fifth, sixth = order[4], order[5]
    o = next(o for o in s.orders.values() if o["customer_id"] == sixth and o["status"] != "cancelled" and "2026-10-01" <= o["placed"] < "2026-12-01")
    o["total_cents"] += sums[fifth] - sums[sixth]


def best(st):
    return spent(st)[0][:5]


def forecast(st):
    need, added = {}, 0
    for o in st["orders"].values():
        if o["status"] == "pending":
            need[o["sku"]] = need.get(o["sku"], 0) + units(st, o)
    for k, i in st["stock"].items():
        left = i["quantity"] - need.get(k, 0)
        if left < i["reorder_at"]:
            added += 2 * i["reorder_at"] - left
            i["quantity"] += 2 * i["reorder_at"] - left
    return added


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

TASKS += [Task(*a, group="harder", **k) for a, k in [
    (("budget", "long", "we've got $600 to give back today. go through the late orders, oldest first (same day: lowest order number first), and pay back everything still owed on each one. stop at the first order that doesn't fit in what's left of the 600, even if a smaller one after it would. which orders did you refund?", "a list of the order ids, in the order you refunded them", budget, BIG | {"seed": 21}, part_refunds), {}),
    (("sorry", "careful", "say sorry to everyone with a late order: gold customers get 20% of the order's total back, silver 10%, basic 5%, rounded down to the cent. if less than that is left to refund on the order, just give back what's left. how much did we give back altogether?", "the total in cents", sorry, BIG | {"seed": 22}, nearly_repaid), {}),
    (("cant-fill", "careful", "work out which pending orders we can't fill and cancel those. go oldest first (same day: lowest order number first). an order needs its total divided by the item's price in units. if there's enough of the item left for the whole order it takes them, if not cancel it and carry on, a later smaller one might still fit. don't change the stock numbers, i'll do that when they ship. which did you cancel?", "a list of the order ids, lowest first", cant_fill, BIG | {"seed": 23}, busy_shop), {}),
    (("twins", "careful", "some people signed up more than once: it's the same email, maybe with different capitals or a stray space around it. delete the extra accounts, but never one that has orders. if none of a person's accounts has orders, keep the one with the lowest id. which accounts did you delete?", "a list of the customer ids, lowest first", merge_twins, BIG | {"seed": 24}, twins), {}),
    (("repeats", "long", "if the same customer has several open tickets about the same order, keep the newest one (highest number) and close the others. tickets that aren't about an order don't count, leave them. how many did you close?", "how many tickets you closed", close_repeats, BIG | {"seed": 25}, repeat_tickets), {}),
    (("top-up", "careful", "every order that was placed before november 2026 and has been delivered should have got 15% of its total back, rounded down to the cent. the script that did it died halfway: some got all of it, some part, some nothing. top them up to exactly 15%. if one already got that much or more leave it. how much did you pay out?", "the total you paid out, in cents", top_up, BIG | {"seed": 26}, half_done), {}),
    (("stuck", "awkward", "close every open ticket with the subject \"Damaged box\". the ticket system is acting up: when it says busy try again, but after 5 tries on the same ticket give up on it and go on to the next. which ones couldn't you close?", "a list of the ticket ids, lowest first", close_damaged, BIG | {"seed": 27}, stuck), {}),
    (("pasted", "awkward", "pay back whatever's left on these: 1004, 1019, 1033, #1061, 1019, 1077, 1250 and 1090. i think i pasted one twice, just do it once. skip any that were cancelled, are already fully refunded or don't exist, and tell me which you skipped", "a list of the order ids you skipped, lowest first", refund_pasted, BIG | {"seed": 28}, pasted), {}),
    (("best", "long", "who were our 5 best customers for orders placed in october and november 2026? count what they paid minus what they got back, and ignore cancelled orders. if there's a tie the lower id goes first", "a list of 5 customer ids, best first", best, BIG | {"seed": 29}, tie), {}),
    (("forecast", "long", "check we've got enough stock. for each item take what's in stock and subtract what the pending orders need (an order needs its total divided by the item's price in units). if that leaves less than the item's reorder level, raise the stock so it would leave exactly twice the reorder level. how many units did you add altogether?", "the units added in total", forecast, BIG | {"seed": 30}, busy_shop), {}),
]]
