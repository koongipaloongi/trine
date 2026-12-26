import { get_order } from "./tools.js";
const o = await get_order(1042);
console.log("ANSWER: " + JSON.stringify(o.total_cents));
