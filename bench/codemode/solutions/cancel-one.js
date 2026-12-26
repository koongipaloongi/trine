import { cancel_order } from "./tools.js";
const o = await cancel_order(1042);
console.log("ANSWER: " + JSON.stringify(o.total_cents));
