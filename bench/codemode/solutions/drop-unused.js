import { list_customers, list_orders, list_tickets, delete_customer } from "./tools.js";
let customersPage = await list_customers(1);
const customers = [...customersPage.items];
while (customersPage.next_page) {
  customersPage = await list_customers(customersPage.next_page);
  customers.push(...customersPage.items);
}
let ordersPage = await list_orders("", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
let ticketsPage = await list_tickets("", 1);
const tickets = [...ticketsPage.items];
while (ticketsPage.next_page) {
  ticketsPage = await list_tickets("", ticketsPage.next_page);
  tickets.push(...ticketsPage.items);
}
const used = new Set([...orders, ...tickets].map((x) => x.customer_id));
const gone = customers.filter((c) => c.tier === "basic" && !used.has(c.id)).map((c) => c.id);
for (const id of gone) await delete_customer(id);
console.log("ANSWER: " + JSON.stringify(gone));
