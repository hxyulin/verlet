// @ts-check
// Opens MCAP files in the web viewer that `media` holds. The viewer decodes
// and draws the file. This side only names it and lets the page read it.
// It uses no Node API, so the same file also runs on vscode.dev.
const vscode = require("vscode");

const VIEW = "verlet.replay";

/** @typedef {{ uri: vscode.Uri, reason?: string, error?: string }} Opened */

/**
 * The viewer page with the recording's address and a policy that lets it
 * load only the extension's assets and the recording's folder.
 * @param {string} page
 * @param {vscode.Webview} webview
 * @param {vscode.Uri} media
 * @param {vscode.Uri} file
 */
function html(page, webview, media, file) {
  const attribute = (/** @type {string} */ text) =>
    text.replace(/[&"<>]/g, c => `&#${c.charCodeAt(0)};`);
  const source = webview.cspSource;
  const policy = [
    "default-src 'none'",
    `script-src ${source} 'wasm-unsafe-eval'`,
    `style-src ${source} 'unsafe-inline'`,
    `connect-src ${source}`,
  ].join("; ");
  const name = file.path.slice(file.path.lastIndexOf("/") + 1);
  // A function replacement keeps `$` in a file name as it is.
  const swap = (/** @type {string} */ from, /** @type {string} */ to) => {
    if (!page.includes(from)) throw Error(`The viewer page has no ${from}`);
    page = page.replace(from, () => to);
  };
  swap("./viewer.js", webview.asWebviewUri(vscode.Uri.joinPath(media, "viewer.js")).toString());
  swap('<link rel="icon" type="image/svg+xml" href="./verlet.svg">', "");
  // The page's own colors follow the system. An editor follows VS Code.
  swap("</style>", `  body { --ground: var(--vscode-editor-background); --surface: var(--vscode-sideBar-background);
    --text: var(--vscode-editor-foreground); --muted: var(--vscode-descriptionForeground);
    --line: var(--vscode-panel-border); --trace: var(--vscode-charts-blue); padding: 0; color: var(--text); background: var(--ground); }
</style>`);
  swap('<meta charset="utf-8">', `<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy}">`);
  swap("<html", `<html data-url="${attribute(webview.asWebviewUri(file).toString())}"`
    + ` data-name="${attribute(name)}"`);
  return page;
}

/** @param {vscode.ExtensionContext} context */
exports.activate = context => {
  const log = vscode.window.createOutputChannel("Verlet", { log: true });
  const media = vscode.Uri.joinPath(context.extensionUri, "media");
  /** @type {vscode.EventEmitter<Opened>} */
  const opened = new vscode.EventEmitter();

  /** @type {vscode.CustomReadonlyEditorProvider} */
  const provider = {
    openCustomDocument: uri => ({ uri, dispose() {} }),
    async resolveCustomEditor({ uri }, panel) {
      const { webview } = panel;
      // Set the folders before the page. A later change reloads it.
      webview.options = {
        enableScripts: true,
        localResourceRoots: [media, vscode.Uri.joinPath(uri, "..")],
      };
      webview.onDidReceiveMessage(message => {
        if (message.reason) log.warn(`No WebGPU, so one signal replays: ${message.reason}`);
        if (message.error) log.error(message.error);
        else log.info(`Opened ${uri.toString(true)}`);
        opened.fire({ uri, reason: message.reason, error: message.error });
      });
      const page = await vscode.workspace.fs.readFile(vscode.Uri.joinPath(media, "index.html"));
      webview.html = html(new TextDecoder().decode(page), webview, media, uri);
    },
  };

  context.subscriptions.push(
    log,
    opened,
    vscode.window.registerCustomEditorProvider(VIEW, provider, {
      // The page holds the playhead and layout. Keep it behind other tabs.
      webviewOptions: { retainContextWhenHidden: true },
      supportsMultipleEditorsPerDocument: true,
    }),
    vscode.commands.registerCommand("verlet.openReplay", async (/** @type {vscode.Uri | undefined} */ uri) => {
      uri ??= (await vscode.window.showOpenDialog({ filters: { "MCAP recording": ["mcap"] } }))?.[0];
      if (uri) await vscode.commands.executeCommand("vscode.openWith", uri, VIEW);
    }),
  );
  // The test waits for this event.
  return { onDidOpen: opened.event };
};
