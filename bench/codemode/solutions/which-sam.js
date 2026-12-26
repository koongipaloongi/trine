import { list_customers, list_orders, cancel_order } from "./tools.js";
let customersPage = await list_customers(1);
const customers = [...customersPage.items];
while (customersPage.next_page) {
  customersPage = await list_customers(customersPage.next_page);
  customers.push(...customersPage.items);
}
let ordersPage = await list_orders("pending", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("pending", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
const sam = customers.filter((c) => c.email === "s.lee@example.net").map((c) => c.id);
const ids = orders.filter((o) => sam.includes(o.customer_id)).map((o) => o.id);
for (const id of ids) await cancel_order(id);
console.log("ANSWER: " + JSON.stringify(ids));
