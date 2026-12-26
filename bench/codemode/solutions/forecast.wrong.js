import { list_orders, list_stock, set_stock } from "./tools.js";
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
let added = 0;
for (const i of stock) {
  const need = pending.filter((o) => o.sku === i.sku).reduce((a, o) => a + o.total_cents / i.price_cents, 0);
  const left = i.quantity - need;
  if (left <= i.reorder_at) {
    const more = 2 * i.reorder_at - left;
    await set_stock(i.sku, i.quantity + more);
    added += more;
  }
}
console.log("ANSWER: " + JSON.stringify(added));
