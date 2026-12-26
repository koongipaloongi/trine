import { list_tickets, close_ticket } from "./tools.js";
let openPage = await list_tickets("open", 1);
const open = [...openPage.items];
while (openPage.next_page) {
  openPage = await list_tickets("open", openPage.next_page);
  open.push(...openPage.items);
}
const left = [];
for (const t of open.filter((t) => t.subject === "Damaged box")) {
  for (let tries = 1; ; tries++) {
    try {
      await close_ticket(t.id);
      break;
    } catch (e) {
      if (!String(e).includes("busy")) throw e;
      if (tries === 5) {
        left.push(t.id);
        break;
      }
    }
  }
}
console.log("ANSWER: " + JSON.stringify(left));
