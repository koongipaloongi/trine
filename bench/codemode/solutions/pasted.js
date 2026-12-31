import { get_order, refund_order } from "./tools.js";
const skipped = [];
for (const id of new Set([1004, 1019, 1033, 1061, 1019, 1077, 1250, 1090])) {
  const o = await get_order(id).catch((e) => {
    if (String(e).includes("no order")) return null;
    throw e;
  });
  if (!o || o.status === "cancelled" || o.status === "refunded") skipped.push(id);
  else await refund_order(id, o.total_cents - o.refunded_cents);
}
console.log("ANSWER: " + JSON.stringify(skipped.sort((a, b) => a - b)));
