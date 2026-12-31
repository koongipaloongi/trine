import { list_tickets, list_orders } from "./tools.js";
let openPage = await list_tickets("open", 1);
const open = [...openPage.items];
while (openPage.next_page) {
  openPage = await list_tickets("open", openPage.next_page);
  open.push(...openPage.items);
}
let ordersPage = await list_orders("", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
const total = new Map(orders.map((o) => [o.id, o.total_cents]));
let sum = 0;
let skipped = 0;
for (const t of open) {
  const cents = t.order_id === null ? undefined : total.get(t.order_id);
  if (t.order_id === null) skipped++;
  sum += cents ?? 0;
}
console.log("ANSWER: " + JSON.stringify([sum, skipped]));
