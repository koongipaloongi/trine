// Runs editors/vscode/extension.js with a stand-in for VS Code (no editor needed):
//   node tools/vscode_check.js path/to/trine
const assert = require("assert");
const fs = require("fs");
const Module = require("module");
const path = require("path");

const dir = path.join(__dirname, "..", "editors", "vscode");
const trine = path.resolve(process.argv[2]);
let setting = trine;
const said = [];
const found = {};
const vscode = {
  workspace: { getConfiguration: () => ({ get: () => setting }) },
  window: { showErrorMessage: async (m) => void said.push(m), activeTextEditor: { document: { languageId: "trine" } } },
  env: { openExternal: () => assert.fail("opened a page without being asked") },
  Uri: { parse: (x) => x },
  debug: {
    registerDebugConfigurationProvider: (type, p) => ((found.type = type), (found.config = p)),
    registerDebugAdapterDescriptorFactory: (_, f) => (found.adapter = f),
  },
  DebugAdapterExecutable: class {
    constructor(command, args, options) {
      Object.assign(this, { command, args, options });
    }
  },
};
const load = Module._load;
Module._load = (name, ...rest) => (name === "vscode" ? vscode : load(name, ...rest));
const ext = require(path.join(dir, "extension.js"));

(async () => {
  const subscriptions = [];
  ext.activate({ subscriptions });
  assert.strictEqual(subscriptions.length, 2);
  assert.strictEqual(found.type, "trine");
  const resolve = (c) => found.config.resolveDebugConfiguration(undefined, c);
  const given = await resolve({});
  assert.deepStrictEqual([given.program, given.grants], ["${file}", []]);
  const mine = { type: "trine", request: "launch", program: "a.tr" };
  assert.strictEqual(await resolve(mine), mine);

  for (const [v, ok] of [["trine 1.4.0 (language 1.0)", true], ["trine 1.10.2 (", true], ["trine 2.0.0 (", true], ["trine 1.3.0 (", false], ["", false]]) {
    assert.strictEqual(ext.canDebug(v), ok, v);
  }
  const session = { configuration: { program: "/x/a.tr" }, workspaceFolder: { uri: { fsPath: "/work" } } };
  const got = await found.adapter.createDebugAdapterDescriptor(session);
  const version = JSON.parse(fs.readFileSync(path.join(dir, "package.json"), "utf8")).version;
  if (ext.canDebug(`trine ${version} `)) {
    assert.deepStrictEqual([got.command, got.args, got.options.cwd], [trine, ["dap"], "/work"]);
  }
  // an older Trine (Node stands in for it: its version is not Trine's)
  setting = process.execPath;
  assert.strictEqual(await resolve(mine), undefined);
  assert.match(said.pop(), /needs Trine 1\.4 or later/);
  setting = trine;
  // a relative path, a missing one, and nothing on the PATH: a message, not a program from the open folder
  for (const s of ["trine", path.join(__dirname, "none"), ""]) {
    setting = s;
    process.env.PATH = [".", ""].join(path.delimiter);
    // (undefined ends it there; once a session has begun, VS Code adds a puzzling message of its own)
    assert.strictEqual(await resolve(mine), undefined);
    assert.match(said.pop(), /wasn't found/);
    assert.strictEqual(said.length, 0);
  }
  setting = "";
  process.env.PATH = [".", path.dirname(trine)].join(path.delimiter);
  assert.strictEqual(ext.findTrine(), trine);

  // the grammar's expressions are valid, and colour what they should
  const g = JSON.parse(fs.readFileSync(path.join(dir, "trine.tmLanguage.json"), "utf8"));
  const all = [];
  const walk = (x) => Object.entries(x).forEach(([k, v]) => (["match", "begin", "end"].includes(k) ? all.push([x.name, new RegExp(v, "m")]) : typeof v === "object" && walk(v)));
  walk(g);
  const names = (text) => all.filter(([n, r]) => n && r.test(text)).map(([n]) => n);
  assert(names("  requires n > 0").includes("keyword.other.trine") && !names("requires = 3").includes("keyword.other.trine"));
  assert(names("let x = 3").includes("keyword.trine") && !names("letter").includes("keyword.trine"));
  console.log(`vscode extension ${version}: ok`);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
