// Runs every example through the playground's WASI layer (wasi_shim.js) in Node, exactly as the
// browser page does, and compares with the expected output.
//   node playground/test_node.mjs target/wasm32-wasip1/release/trine.wasm
import { readFileSync, readdirSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { runWasi } from "./wasi_shim.js";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const module = new WebAssembly.Module(readFileSync(process.argv[2]));
const files = {};
for (const d of ["examples", "examples/modules"])
  for (const f of readdirSync(join(root, d))) if (f.endsWith(".tr")) files[`${d}/${f}`] = readFileSync(join(root, d, f), "utf8");
let bad = 0, n = 0;
for (const name of Object.keys(files).filter((f) => !f.includes("modules/")).sort()) {
  const out = join(root, name.replace(/\.tr$/, ".out"));
  if (!existsSync(out)) continue;
  const want = readFileSync(out, "utf8");
  for (const engine of ["--vm", "--interp"]) {
    n++;
    const r = runWasi(module, { args: ["run", name, engine], env: { TRINE_NO_CACHE: "1", TRINE_NO_STORE: "1" }, files });
    if (r.stdout !== want) { bad++; console.log(`MISMATCH ${name} ${engine} (exit ${r.code})\n${r.stderr.slice(-500)}`); }
  }
}
// an error is reported with its source line, as on the command line
const e = runWasi(module, { args: ["run", "main.tr", "--vm"], env: { TRINE_NO_CACHE: "1", TRINE_NO_STORE: "1" }, files: { "main.tr": "fn main():\n  print(1 / 0)\n" } });
if (e.code === 0 || !e.stderr.includes("division by zero")) { bad++; console.log("MISMATCH runtime error:", e.code, e.stderr); }
n++;
console.log(`${n} playground runs: ${bad} mismatch(es)`);
process.exit(bad ? 1 : 0);
