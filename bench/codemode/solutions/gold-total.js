import { list_customers, list_orders } from "./tools.js";
let customersPage = await list_customers(1);
const customers = [...customersPage.items];
while (customersPage.next_page) {
  customersPage = await list_customers(customersPage.next_page);
  customers.push(...customersPage.items);
}
let ordersPage = await list_orders("delivered", 1);
const orders = [...ordersPage.items];
while (ordersPage.next_page) {
  ordersPage = await list_orders("delivered", ordersPage.next_page);
  orders.push(...ordersPage.items);
}
const gold = new Set(customers.filter((c) => c.tier === "gold").map((c) => c.id));
console.log("ANSWER: " + JSON.stringify(orders.filter((o) => gold.has(o.customer_id)).reduce((a, o) => a + o.total_cents, 0)));
