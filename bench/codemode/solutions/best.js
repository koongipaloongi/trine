import { list_orders } from "./tools.js";
let ordersPage = await list_orders("", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
const sums = new Map();
for (const o of orders) {
  if (o.status !== "cancelled" && o.placed >= "2026-10-01" && o.placed < "2026-12-01") sums.set(o.customer_id, (sums.get(o.customer_id) ?? 0) + o.total_cents - o.refunded_cents);
}
const ranked = [...sums].sort((a, b) => b[1] - a[1] || a[0] - b[0]);
console.log("ANSWER: " + JSON.stringify(ranked.slice(0, 5).map((r) => r[0])));
