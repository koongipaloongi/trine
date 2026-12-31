import { list_tickets, close_ticket } from "./tools.js";
let openPage = await list_tickets("open", 1);
const open = [...openPage.items];
while (openPage.next_page) {
  openPage = await list_tickets("open", openPage.next_page);
  open.push(...openPage.items);
}
open.sort((a, b) => b.id - a.id);
const seen = new Set();
let closed = 0;
for (const t of open) {
  if (t.order_id === null) continue;
  const key = t.customer_id + "/" + t.order_id;
  if (seen.has(key)) {
    await close_ticket(t.id);
    closed++;
  }
  seen.add(key);
}
console.log("ANSWER: " + JSON.stringify(closed));
