import { list_orders, list_tickets, close_ticket } from "./tools.js";
let ordersPage = await list_orders("cancelled", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("cancelled", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
let openPage = await list_tickets("open", 1);
const open = [...openPage.items];
while (openPage.next_page) {
  openPage = await list_tickets("open", openPage.next_page);
  open.push(...openPage.items);
}
const dead = new Set(orders.map((o) => o.id));
let closed = 0;
for (const t of open) {
  if (t.order_id !== null && dead.has(t.order_id)) {
    await close_ticket(t.id);
    closed++;
  }
}
console.log("ANSWER: " + JSON.stringify(closed));
