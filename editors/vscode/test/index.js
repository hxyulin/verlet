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
      setTimeout(() => reject(Error(`The viewer did not report on ${uri}`)), 30_000);
    });
    await vscode.commands.executeCommand("verlet.openReplay", uri);
    return result;
  }

  const broken = file("broken.mcap");
  writeFileSync(broken.fsPath, "not a recording");
  assert.match((await open(broken)).error, /^Could not open broken\.mcap\. /);

  // Characters that HTML, a URL or String.replace would treat specially.
  const demo = file("a & $' #1 %20.mcap");
  copyFileSync(process.env.VERLET_TEST_MCAP, demo.fsPath);
  const good = await open(demo);
  assert.equal(good.error, undefined);
  assert.equal(good.uri.toString(), demo.toString());
  if (process.env.VERLET_TEST_WEBGPU) assert.equal(good.reason, undefined);
  // Time to look at the window or attach a debugger.
  await new Promise(resolve => setTimeout(resolve, Number(process.env.VERLET_TEST_HOLD_MS ?? 0)));
  return `WebGPU: ${good.reason ?? "yes"}`;
}

// The macOS command drops the output of the window, so leave it in a file.
exports.run = async () => {
  const result = join(process.env.VERLET_TEST_DIR, "result");
  try {
    writeFileSync(result, `ok. ${await check()}\n`);
  } catch (e) {
    writeFileSync(result, `${e.stack}\n`);
    throw e;
  }
};
