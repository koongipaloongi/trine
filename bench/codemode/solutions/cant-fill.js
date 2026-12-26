import { list_orders, list_stock, cancel_order } from "./tools.js";
let pendingPage = await list_orders("pending", 1);
const pending = [...pendingPage.items];
while (pendingPage.next_page) {
  pendingPage = await list_orders("pending", pendingPage.next_page);
  pending.push(...pendingPage.items);
}
let stockPage = await list_stock(1);
const stock = [...stockPage.items];
while (stockPage.next_page) {
  stockPage = await list_stock(stockPage.next_page);
  stock.push(...stockPage.items);
}
pending.sort((a, b) => (a.placed < b.placed ? -1 : a.placed > b.placed ? 1 : a.id - b.id));
const item = new Map(stock.map((i) => [i.sku, { ...i }]));
const ids = [];
for (const o of pending) {
  const i = item.get(o.sku);
  if (!i) throw new Error("no item " + o.sku);
  const units = o.total_cents / i.price_cents;
  if (units <= i.quantity) i.quantity -= units;
  else {
    await cancel_order(o.id);
    ids.push(o.id);
  }
}
console.log("ANSWER: " + JSON.stringify(ids.sort((a, b) => a - b)));
