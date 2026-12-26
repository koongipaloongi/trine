import { list_orders, refund_order } from "./tools.js";
let ordersPage = await list_orders("delivered", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("delivered", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
let paid = 0;
for (const o of orders) {
  const cents = Math.floor((o.total_cents * 15) / 100) - o.refunded_cents;
  if (o.placed < "2026-11-01" && cents > 0) {
    await refund_order(o.id, cents);
    paid += cents;
  }
}
console.log("ANSWER: " + JSON.stringify(paid));
