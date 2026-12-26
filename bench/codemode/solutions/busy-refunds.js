import { list_orders, refund_order } from "./tools.js";
let latePage = await list_orders("late", 1);
const late = [...latePage.items];
while (latePage.next_page) {
  latePage = await list_orders("late", latePage.next_page);
  late.push(...latePage.items);
}
const old = late.filter((o) => o.placed < "2026-11-01");
for (const o of old) {
  for (;;) {
    try {
      await refund_order(o.id, o.total_cents - o.refunded_cents);
      break;
    } catch (e) {
      if (!String(e).includes("busy")) throw e;
    }
  }
}
console.log("ANSWER: " + JSON.stringify(old.length));
