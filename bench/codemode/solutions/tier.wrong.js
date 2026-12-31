import { get_customer } from "./tools.js";
const c = await get_customer(8);
console.log("ANSWER: " + JSON.stringify(c.tier));
