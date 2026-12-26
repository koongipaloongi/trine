import { list_orders, refund_order } from "./tools.js";
let latePage = await list_orders("late", 1);
const late = [...latePage.items];
while (latePage.next_page) {
  latePage = await list_orders("late", latePage.next_page);
  late.push(...latePage.items);
}
late.sort((a, b) => (a.placed < b.placed ? -1 : a.placed > b.placed ? 1 : a.id - b.id));
let left = 60000;
const ids = [];
for (const o of late) {
  const owed = o.total_cents - o.refunded_cents;
  if (owed > left) continue;
  await refund_order(o.id, owed);
  left -= owed;
  ids.push(o.id);
}
console.log("ANSWER: " + JSON.stringify(ids));
