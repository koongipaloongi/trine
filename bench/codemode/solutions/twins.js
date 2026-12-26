import { list_customers, list_orders, delete_customer } from "./tools.js";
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
const has = new Set(orders.map((o) => o.customer_id));
const people = Object.values(Object.groupBy(customers, (c) => c.email.trim().toLowerCase()));
const gone = people.flatMap((all) => {
  const ids = (all ?? []).map((c) => c.id).sort((a, b) => a - b);
  const without = ids.filter((id) => !has.has(id));
  return without.length === ids.length ? without.slice(1) : without;
});
gone.sort((a, b) => a - b);
for (const id of gone) await delete_customer(id);
console.log("ANSWER: " + JSON.stringify(gone));
