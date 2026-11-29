// The playground's worker: compiles trine.wasm once, then runs one command per message.
import { runWasi } from "./wasi_shim.js";

let modulePromise = WebAssembly.compileStreaming(fetch("trine.wasm"));
const examples = fetch("examples.json").then((r) => r.json());

onmessage = async ({ data }) => {
  const module = await modulePromise;
  const files = Object.assign({}, await examples, { "main.tr": data.source });
  const t0 = performance.now();
  const r = runWasi(module, {
    args: [...data.args],
    env: { TRINE_NO_CACHE: "1", TRINE_NO_STORE: "1" },
    files,
  });
  postMessage({ ...r, files: undefined, ms: performance.now() - t0 });
};
