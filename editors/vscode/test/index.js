// Runs inside VS Code. `run.sh` starts it.
const assert = require("node:assert/strict");
const { copyFileSync, writeFileSync } = require("node:fs");
const { join } = require("node:path");
const vscode = require("vscode");

async function check() {
  const api = await vscode.extensions.getExtension("hxyulin.verlet").activate();
  const dir = process.env.VERLET_TEST_DIR;
  const file = name => vscode.Uri.file(join(dir, name));

  async function open(uri) {
    const result = new Promise((resolve, reject) => {
      api.onDidOpen(resolve);
      setTimeout(() => reject(Error(`The workbench did not report on ${uri}`)), 30_000);
    });
    await vscode.commands.executeCommand(...(uri ? ["verlet.openFile", uri] : ["verlet.open"]));
    return result;
  }

  assert.equal((await open()).error, undefined);

  // The workbench shows what is wrong with a file that it can read.
  const broken = file("broken.mcap");
  writeFileSync(broken.fsPath, "not a recording");
  assert.equal((await open(broken)).error, undefined);

  const missing = await open(file("missing.mcap"));
  assert.match(missing.error, /missing\.mcap/);

  // Characters that HTML, a URL or String.replace would treat specially.
  const demo = file("a & $' #1 %20.mcap");
  copyFileSync(process.env.VERLET_TEST_MCAP, demo.fsPath);
  const good = await open(demo);
  assert.equal(good.error, undefined);
  assert.equal(good.uri.toString(), demo.toString());
  // Time to look at the window or attach a debugger.
  await new Promise(resolve => setTimeout(resolve, Number(process.env.VERLET_TEST_HOLD_MS ?? 0)));
}

// The macOS command drops the output of the window, so leave it in a file.
exports.run = async () => {
  const result = join(process.env.VERLET_TEST_DIR, "result");
  try {
    await check();
    writeFileSync(result, "ok\n");
  } catch (e) {
    writeFileSync(result, `${e.stack}\n`);
    throw e;
  }
};
