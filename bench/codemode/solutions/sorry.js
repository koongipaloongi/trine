import { list_orders, list_customers, refund_order } from "./tools.js";
let latePage = await list_orders("late", 1);
const late = [...latePage.items];
while (latePage.next_page) {
  latePage = await list_orders("late", latePage.next_page);
  late.push(...latePage.items);
}
let customersPage = await list_customers(1);
const customers = [...customersPage.items];
while (customersPage.next_page) {
  customersPage = await list_customers(customersPage.next_page);
  customers.push(...customersPage.items);
}
const tier = new Map(customers.map((c) => [c.id, c.tier]));
let paid = 0;
for (const o of late) {
  const t = tier.get(o.customer_id);
  const share = t === "gold" ? 20 : t === "silver" ? 10 : 5;
  const cents = Math.min(Math.floor((o.total_cents * share) / 100), o.total_cents - o.refunded_cents);
  await refund_order(o.id, cents);
  paid += cents;
}
console.log("ANSWER: " + JSON.stringify(paid));
