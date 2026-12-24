// @ts-check
// The entry point where Node exists. Only it can start the Verlet helper.
const vscode = require("vscode");
const { existsSync } = require("node:fs");
const { start } = require("./extension");
const { Helper } = require("./helper");

/** @param {vscode.ExtensionContext} context */
exports.activate = context => start(context, log => {
  const program = process.platform === "win32" ? "verlet.exe" : "verlet";
  const bundled = context.asAbsolutePath(`bin/${program}`);
  return new Helper(() => {
    const chosen = vscode.workspace.getConfiguration("verlet").get("cliPath", "");
    return chosen || (existsSync(bundled) ? bundled : program);
  }, text => log.info(text));
});
