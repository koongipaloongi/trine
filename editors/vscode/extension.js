// Starts `trine dap` for VS Code's debugger. Everything else (stepping, variables, permissions) is
// in the trine program itself.
const vscode = require("vscode");
const fs = require("fs");
const path = require("path");
const { execFile } = require("child_process");

const INSTALL = "https://trine-lang.org/install.html";

/** The trine program: the setting, or the first one in a folder of the PATH (never the open folder's). */
function findTrine() {
  const set = vscode.workspace.getConfiguration("trine").get("path");
  if (set) return path.isAbsolute(set) && isFile(set) ? set : undefined;
  const name = process.platform === "win32" ? "trine.exe" : "trine";
  return (process.env.PATH || "")
    .split(path.delimiter)
    .filter((d) => path.isAbsolute(d))
    .map((d) => path.join(d, name))
    .find(isFile);
}

function isFile(p) {
  try {
    return fs.statSync(p).isFile();
  } catch {
    return false;
  }
}

/** The first version with `trine dap` is 1.4. */
function canDebug(version) {
  const m = /trine (\d+)\.(\d+)\./.exec(version);
  return m !== null && (Number(m[1]) > 1 || (Number(m[1]) === 1 && Number(m[2]) >= 4));
}

function version(trine) {
  return new Promise((done) => execFile(trine, ["version"], { timeout: 10000 }, (e, out) => done(e ? "" : String(out))));
}

async function complain(message) {
  if ((await vscode.window.showErrorMessage(message, "How to install Trine")) !== undefined) {
    vscode.env.openExternal(vscode.Uri.parse(INSTALL));
  }
}

const configurations = {
  // F5 with no launch.json: the open file, with no permissions. Without a Trine that can debug,
  // it ends here, with one message (undefined: no session starts).
  async resolveDebugConfiguration(_folder, config) {
    const trine = findTrine();
    if (!trine) {
      complain("Trine wasn't found. Install it, or set `trine.path` to the full path of the trine program.");
      return undefined;
    }
    if (!canDebug(await version(trine))) {
      complain(`Debugging needs Trine 1.4 or later, and ${trine} is older.`);
      return undefined;
    }
    const file = vscode.window.activeTextEditor && vscode.window.activeTextEditor.document;
    if (!config.type && !config.request && file && file.languageId === "trine") {
      return { type: "trine", request: "launch", name: "Debug this Trine file", program: "${file}", grants: [] };
    }
    return config;
  },
};

const adapters = {
  createDebugAdapterDescriptor(session) {
    const trine = findTrine();
    if (!trine) return undefined;
    const folder = session.workspaceFolder && session.workspaceFolder.uri.fsPath;
    const cwd = session.configuration.cwd || folder || path.dirname(session.configuration.program || trine);
    return new vscode.DebugAdapterExecutable(trine, ["dap"], { cwd });
  },
};

function activate(context) {
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider("trine", configurations),
    vscode.debug.registerDebugAdapterDescriptorFactory("trine", adapters)
  );
}

module.exports = { activate, canDebug, findTrine };
