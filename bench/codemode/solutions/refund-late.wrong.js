import { list_orders, refund_order } from "./tools.js";
const late = (await list_orders("late", 1)).items;
const old = late.filter((o) => o.placed < "2026-11-01");
for (const o of old) await refund_order(o.id, o.total_cents - o.refunded_cents);
console.log("ANSWER: " + JSON.stringify(old.length));
