import { list_stock, set_stock } from "./tools.js";
let stockPage = await list_stock(1);
const stock = [...stockPage.items];
while (stockPage.next_page) {
  stockPage = await list_stock(stockPage.next_page);
  stock.push(...stockPage.items);
}
let added = 0;
for (const i of stock) {
  if (i.quantity <= i.reorder_at) {
    await set_stock(i.sku, 3 * i.reorder_at);
    added += 3 * i.reorder_at - i.quantity;
  }
}
console.log("ANSWER: " + JSON.stringify(added));
