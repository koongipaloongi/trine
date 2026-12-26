"""The mock shop: its data, its tools, and the local server every language calls.

Each run gets its own Shop. Tools behave the same whoever calls them, check their arguments' types
as most tool servers do, and log every call.
"""
import copy, json, random, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PAGE = 25

# name: (description, {parameter: (type, description)}, result)
TOOLS = {
    "list_orders": ("One page of orders, oldest id first.", {"status": ("str", "only this status, or \"\" for all: pending, shipped, late, delivered, cancelled, refunded"), "page": ("int", "1 is the first page")}, "OrderPage"),
    "get_order": ("One order. Fails if there is none with this id.", {"id": ("int", "the order's id")}, "Order"),
    "cancel_order": ("Cancel an order. Fails unless it is pending.", {"id": ("int", "the order's id")}, "Order"),
    "refund_order": ("Pay back part or all of an order. Fails if that is more than is left to refund. The status becomes refunded once all of it is paid back.", {"id": ("int", "the order's id"), "cents": ("int", "the amount, in cents")}, "Order"),
    "list_customers": ("One page of customers, lowest id first.", {"page": ("int", "1 is the first page")}, "CustomerPage"),
    "get_customer": ("One customer. Fails if there is none with this id.", {"id": ("int", "the customer's id")}, "Customer"),
    "delete_customer": ("Delete a customer for good.", {"id": ("int", "the customer's id")}, "Customer"),
    "list_stock": ("One page of stock items, by sku.", {"page": ("int", "1 is the first page")}, "StockPage"),
    "set_stock": ("Set how many of an item are in stock.", {"sku": ("str", "the item's sku"), "quantity": ("int", "the new quantity")}, "StockItem"),
    "list_tickets": ("One page of support tickets, lowest id first.", {"status": ("str", "open, closed, or \"\" for all"), "page": ("int", "1 is the first page")}, "TicketPage"),
    "close_ticket": ("Close a support ticket. Fails if it is already closed.", {"id": ("int", "the ticket's id")}, "Ticket"),
}
# A page is {items, next_page}; next_page is null on the last one.
RECORDS = {
    "Order": {"id": "int", "customer_id": "int", "sku": "str", "status": "str", "placed": "str", "total_cents": "int", "refunded_cents": "int"},
    "Customer": {"id": "int", "name": "str", "email": "str", "tier": "str"},
    "StockItem": {"sku": "str", "name": "str", "quantity": "int", "reorder_at": "int", "price_cents": "int"},
    "Ticket": {"id": "int", "customer_id": "int", "order_id": "int?", "status": "str", "subject": "str"},
}
NOTES = "placed is a date, YYYY-MM-DD. tier is basic, silver or gold. A ticket's order_id is empty when it isn't about an order. Money is in whole cents."


class ToolError(Exception):
    pass


class Shop:
    def __init__(self, orders=120, customers=40, stock=30, tickets=40, seed=1):
        r = random.Random(seed)
        first = "Ada Ben Chloe Dev Elif Femi Grace Hugo Ines Jonas Kira Liam Mina Noor Omar Priya Quinn Rosa Sam Tara".split()
        last = "Abbott Berg Costa Diaz Evans Fox Grant Hale Ito Jensen Khan Lee Moss Novak Okoro Park Raman Silva Tran Weiss".split()
        names = r.sample([f"{a} {b}" for a in first for b in last], customers)
        self.customers = {i: {"id": i, "name": n, "email": n.lower().replace(" ", ".") + "@example.com", "tier": r.choice(["basic", "basic", "silver", "gold"])} for i, n in enumerate(names, 1)}
        self.stock = {f"SKU-{i:03}": {"sku": f"SKU-{i:03}", "name": f"Item {i}", "quantity": r.randint(0, 60), "reorder_at": r.choice([5, 10, 20]), "price_cents": r.randint(300, 9000)} for i in range(1, stock + 1)}
        self.orders = {}
        for i in range(1001, 1001 + orders):
            sku = r.choice(list(self.stock)); total = self.stock[sku]["price_cents"] * r.randint(1, 4)
            st = r.choice(["pending", "shipped", "late", "late", "delivered", "delivered", "cancelled"])
            self.orders[i] = {"id": i, "customer_id": r.randint(1, customers), "sku": sku, "status": st, "placed": f"2026-{r.randint(9, 12):02}-{r.randint(1, 28):02}", "total_cents": total, "refunded_cents": 0}
        subj = ["Where is my order?", "Wrong size", "Please help", "Damaged box", "Question"]
        self.tickets = {i: {"id": i, "customer_id": r.randint(1, customers), "order_id": r.choice([None, *self.orders]) if r.random() > .2 else None, "status": r.choice(["open", "open", "closed"]), "subject": r.choice(subj)} for i in range(1, tickets + 1)}
        self.busy = {}      # (tool, id): how many more times it answers "busy"
        self.log = []
        self.lock = threading.Lock()

    def state(self):
        return copy.deepcopy({k: getattr(self, k) for k in ("customers", "stock", "orders", "tickets")})

    def call(self, name, args):
        with self.lock:
            try:
                out = copy.deepcopy(self._call(name, args))
                self.log.append({"tool": name, "args": args, "ok": True})
                return out
            except ToolError as e:
                self.log.append({"tool": name, "args": args, "ok": False, "error": str(e)})
                raise

    def _call(self, name, args):
        if name not in TOOLS:
            raise ToolError(f"no tool named {name}")
        params = TOOLS[name][1]
        if not isinstance(args, dict) or set(args) != set(params):
            raise ToolError(f"{name} takes exactly: {', '.join(params)}")
        for p, (t, _) in params.items():
            if type(args[p]) is not {"int": int, "str": str}[t]:
                raise ToolError(f"{name}: {p} must be {'a whole number' if t == 'int' else 'text'}")
        if self.busy.get((name, args.get("id")), 0) > 0:
            self.busy[name, args["id"]] -= 1
            raise ToolError("busy, nothing was changed: try again")
        return getattr(self, name)(**args)

    def _page(self, rows, page):
        if page < 1:
            raise ToolError("the first page is 1")
        return {"items": rows[(page - 1) * PAGE:page * PAGE], "next_page": page + 1 if page * PAGE < len(rows) else None}

    def _get(self, table, key, what):
        if key not in table:
            raise ToolError(f"no {what} {key}")
        return table[key]

    def _status(self, status, known):
        if status and status not in known:
            raise ToolError(f"unknown status {status}: use {', '.join(known)}")

    def list_orders(self, status, page):
        self._status(status, ["pending", "shipped", "late", "delivered", "cancelled", "refunded"])
        return self._page([o for o in self.orders.values() if status in ("", o["status"])], page)

    def get_order(self, id):
        return self._get(self.orders, id, "order")

    def cancel_order(self, id):
        o = self.get_order(id)
        if o["status"] != "pending":
            raise ToolError(f"order {id} is {o['status']}, not pending")
        o["status"] = "cancelled"
        return o

    def refund_order(self, id, cents):
        o = self.get_order(id)
        if cents <= 0 or cents > o["total_cents"] - o["refunded_cents"]:
            raise ToolError(f"order {id} has {o['total_cents'] - o['refunded_cents']} cents left to refund")
        o["refunded_cents"] += cents
        if o["refunded_cents"] == o["total_cents"]:
            o["status"] = "refunded"
        return o

    def list_customers(self, page):
        return self._page(list(self.customers.values()), page)

    def get_customer(self, id):
        return self._get(self.customers, id, "customer")

    def delete_customer(self, id):
        self.get_customer(id)
        return self.customers.pop(id)

    def list_stock(self, page):
        return self._page(list(self.stock.values()), page)

    def set_stock(self, sku, quantity):
        s = self._get(self.stock, sku, "item")
        if quantity < 0:
            raise ToolError("quantity can't be negative")
        s["quantity"] = quantity
        return s

    def list_tickets(self, status, page):
        self._status(status, ["open", "closed"])
        return self._page([t for t in self.tickets.values() if status in ("", t["status"])], page)

    def close_ticket(self, id):
        t = self._get(self.tickets, id, "ticket")
        if t["status"] == "closed":
            raise ToolError(f"ticket {id} is already closed")
        t["status"] = "closed"
        return t


class Server:
    """Serves one Shop on a free local port, for as long as the `with` block runs."""

    def __init__(self, shop):
        class H(BaseHTTPRequestHandler):
            def do_POST(h):
                try:
                    body = json.loads(h.rfile.read(int(h.headers["content-length"])))
                    code, out = 200, shop.call(h.path[1:], body)
                except ToolError as e:
                    code, out = 400, {"error": str(e)}
                except (ValueError, TypeError):
                    code, out = 400, {"error": "the arguments aren't valid JSON"}
                data = json.dumps(out).encode()
                h.send_response(code)
                h.send_header("content-type", "application/json")
                h.send_header("content-length", str(len(data)))
                h.end_headers()
                h.wfile.write(data)

            def log_message(h, *a):
                pass
        self.http = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.port = self.http.server_port

    def __enter__(self):
        threading.Thread(target=self.http.serve_forever, kwargs={"poll_interval": .02}, daemon=True).start()
        return self

    def __exit__(self, *_):
        self.http.shutdown()
        self.http.server_close()
