// @ts-check
// Shows the Verlet workbench in editor tabs. The page draws and decodes. This
// side opens the files it asks for, keeps its settings and carries its session
// messages. It uses no Node API, so the same file also runs on vscode.dev.
// There no helper can start, so files open and boards do not.
const vscode = require("vscode");

const REPLAY = "verlet.replay";
const LIVE = "verlet.workbench";
/** What the page may read at once. The reader has the same limit. */
const LARGEST = 128 * 1024 * 1024;
const SETTINGS = "/.verlet/";

/** @typedef {import("./helper").Helper} Helper */
/** @typedef {import("./helper").Port} Port */
/** @typedef {{ uri?: vscode.Uri, error?: string }} Opened */

/** @param {string} path */
const folder = path => path.slice(0, path.lastIndexOf("/"));

// The page names files as URIs do, so a Windows drive follows a slash. Programs
// of that machine need the drive first.
const DRIVE = /^\/(?=[a-z]:(\/|$))/i;
/** @param {string} path */
const native = path => path.replace(DRIVE, "");
/** @param {string} path */
const paged = path => {
  const plain = path.replace(/^\\\\\?\\/, "");
  return /^[a-z]:[\\/]/i.test(plain) ? `/${plain.replaceAll("\\", "/")}` : path;
};

/**
 * The page may load only the assets of the extension. All else it asks for.
 * @param {vscode.Webview} webview
 * @param {vscode.Uri} root
 */
function html(webview, root) {
  const source = webview.cspSource;
  const script = webview.asWebviewUri(vscode.Uri.joinPath(root, "page", "webview.js"));
  return `<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src ${source} 'wasm-unsafe-eval'; style-src 'unsafe-inline'; connect-src ${source}">
<title>Verlet</title>
<style>
  html, body { height: 100%; margin: 0; padding: 0; overflow: hidden; }
  canvas { display: block; width: 100%; height: 100%; outline: none; }
  #problem { padding: 24px; }
</style>
<body>
<canvas id="workbench"></canvas>
<p id="problem" role="alert" hidden></p>
<script type="module" src="${script}"></script>
</body>
</html>`;
}

/**
 * Change how a build job or its answer names files.
 * @param {string} text
 * @param {(path: string) => string} change
 */
function translate(text, change) {
  const { discover, build, project, built, ...rest } = JSON.parse(text);
  for (const recipe of [discover, build, project?.[0]]) {
    if (recipe) recipe.dir = change(recipe.dir);
    if (recipe?.output) recipe.output = change(recipe.output);
  }
  if (built) built.path = change(built.path);
  return JSON.stringify({ discover, build, project, built, ...rest });
}

/** What one page may do. Paths are those of `base`, the same machine as the helper's. */
class Host {
  /**
   * @param {vscode.Webview} webview
   * @param {vscode.Uri} base Its scheme and authority serve every path.
   * @param {vscode.Memento} settings
   * @param {Helper | undefined} helper
   * @param {Set<string>} chosen URIs of the files that the user chose. Another
   *   workbench may have another base, so a path would not be enough.
   */
  constructor(webview, base, settings, helper, chosen) {
    this.webview = webview;
    this.base = base;
    this.settings = settings;
    this.helper = helper;
    /** Folders of the opened documents. Their files name each other. */
    this.folders = new Set();
    this.chosen = chosen;
    /** What each file was when the page last read or wrote it.
     * @type {Map<string, string>} */
    this.known = new Map();
    /** @type {Map<number, Port>} */
    this.ports = new Map();
    /** Cancels the build that runs.
     * @type {(() => void) | undefined} */
    this.stop = undefined;
  }

  /** @param {string} path */
  uri(path) {
    return this.base.with({ path, query: "", fragment: "" });
  }

  /**
   * Only the path reaches the page, so the rest must be that of `base`.
   * @param {vscode.Uri} uri
   */
  path(uri) {
    if (uri.scheme !== this.base.scheme || uri.authority !== this.base.authority) {
      throw Error("Choose a file on the machine and drive share of this workspace.");
    }
    return uri.path;
  }

  /** @param {vscode.Uri} uri */
  async stamp(uri) {
    try {
      const { mtime, size } = await vscode.workspace.fs.stat(uri);
      return { size, text: `${mtime} ${size}` };
    } catch {
      return { size: 0, text: "none" };
    }
  }

  /** @param {string} path */
  async load(path) {
    const uri = this.uri(path);
    const stamp = await this.stamp(uri);
    if (stamp.size > LARGEST) throw Error("Files over 128 MiB open only in the Verlet desktop.");
    // A message carries only a plain array as bytes, and this can be a Buffer.
    const bytes = new Uint8Array(await vscode.workspace.fs.readFile(uri));
    this.known.set(path, stamp.text);
    return bytes;
  }

  /**
   * Open a document, whose folder the page may then read.
   * @param {vscode.Uri} uri
   */
  async open(uri) {
    const path = this.path(uri);
    this.folders.add(folder(path));
    this.chosen.add(this.uri(path).toString());
    return { path, bytes: await this.load(path) };
  }

  /**
   * @param {string} title
   * @param {string[]} extensions
   */
  async pick(title, extensions) {
    const filters = extensions.length ? { Files: extensions } : undefined;
    const [uri] = await vscode.window.showOpenDialog({ title, filters, defaultUri: this.start() }) ?? [];
    return uri ? this.open(uri) : null;
  }

  /**
   * @param {string} title
   * @param {string} name
   * @param {string[]} extensions
   */
  async pickSave(title, name, extensions) {
    const filters = extensions.length ? { Files: extensions } : undefined;
    const start = this.start();
    const defaultUri = start && vscode.Uri.joinPath(start, name);
    const uri = await vscode.window.showSaveDialog({ title, filters, defaultUri });
    if (!uri) return null;
    const path = this.path(uri);
    this.chosen.add(this.uri(path).toString());
    // The dialog asked before it replaces a file, so this one may go. The page
    // learns of it, because some of its files must be new.
    const { text } = await this.stamp(uri);
    this.known.set(path, text);
    return { path, exists: text !== "none" };
  }

  /** @param {string} title */
  async pickFolder(title) {
    const [uri] = await vscode.window.showOpenDialog({
      title, canSelectFiles: false, canSelectFolders: true, defaultUri: this.start(),
    }) ?? [];
    return uri ? this.path(uri) : null;
  }

  start() {
    const [last] = [...this.folders].slice(-1);
    return last ? this.uri(last) : vscode.workspace.workspaceFolders?.[0]?.uri;
  }

  /** @param {string} path */
  async read(path) {
    if (path.startsWith(SETTINGS)) {
      const text = this.settings.get(path);
      return typeof text === "string" ? new TextEncoder().encode(text) : null;
    }
    const near = [...this.folders].some(f => path.startsWith(`${f}/`));
    if (path.split("/").includes("..") || !(near || this.chosen.has(this.uri(path).toString()))) return null;
    return this.load(path).catch(() => null);
  }

  /**
   * @param {string} path
   * @param {Uint8Array} bytes
   */
  async write(path, bytes) {
    if (path.startsWith(SETTINGS)) {
      await this.settings.update(path, new TextDecoder().decode(bytes));
      return;
    }
    const uri = this.uri(path);
    if (!this.known.has(path)) throw Error("Choose where to save it first.");
    if ((await this.stamp(uri)).text !== this.known.get(path)) {
      throw Error("The file changed on disk. Open it again, or save under another name.");
    }
    await vscode.workspace.fs.writeFile(uri, bytes);
    this.known.set(path, (await this.stamp(uri)).text);
  }

  /** @param {string} url */
  async openUrl(url) {
    const uri = vscode.Uri.parse(url, true);
    if (uri.scheme === "https") await vscode.env.openExternal(uri);
  }

  /**
   * The helper, where this workspace may use it. It reads and writes the disk
   * of its machine, and it can run commands there.
   */
  allowed() {
    if (this.base.scheme !== "file") throw Error("Boards need a workspace on disk.");
    if (!vscode.workspace.isTrusted) throw Error("Trust this workspace to use its boards.");
    return this.helper;
  }

  /** @param {string} job */
  async runBuild(job) {
    if (this.stop) throw Error("Another build is running.");
    const build = this.allowed()?.build(translate(job, native));
    if (!build) throw Error("Nothing here can build firmware.");
    this.stop = build.stop;
    try {
      const answer = translate(await build.done, paged);
      const path = JSON.parse(answer).built?.path;
      if (path) this.chosen.add(this.uri(path).toString());
      return answer;
    } finally {
      build.stop();
      this.stop = undefined;
    }
  }

  async stopBuild() {
    this.stop?.();
  }

  /**
   * Show a line of the firmware's source. The build may have named the file by
   * its place on another machine, or by its place in the project.
   * @param {string} path
   * @param {number} line From 1.
   */
  async showSource(path, line) {
    path = paged(path);
    let uri = path.startsWith("/") ? this.uri(path) : undefined;
    if (!uri || (await this.stamp(uri)).text === "none") {
      const parts = path.split("/").filter(part => part && part !== ".");
      const name = (parts.pop() ?? "").replace(/[[\]{}*?]/g, "?");
      const found = await vscode.workspace.findFiles(`**/${name}`, undefined, 100);
      // The candidate that shares the most folders with the path, from its end.
      const shared = (/** @type {vscode.Uri} */ candidate) => {
        const folders = candidate.path.split("/").slice(0, -1).reverse();
        const end = [...parts].reverse();
        const differs = end.findIndex((part, i) => part !== folders[i]);
        return differs < 0 ? end.length : differs;
      };
      uri = found.sort((a, b) => shared(b) - shared(a))[0];
    }
    if (!uri) {
      void vscode.window.showWarningMessage(`This workspace has no ${path}.`);
      return;
    }
    const at = new vscode.Position(Math.max(line - 1, 0), 0);
    await vscode.window.showTextDocument(uri, {
      viewColumn: vscode.ViewColumn.Beside,
      selection: new vscode.Range(at, at),
    });
  }

  /** @param {number} number */
  async connect(number) {
    if (!this.helper) return false;
    this.ports.set(number, await /** @type {Helper} */ (this.allowed()).open(this.view(number)));
    return true;
  }

  /** @param {number} number */
  async share(number) {
    const port = await this.allowed()?.share(this.view(number));
    if (!port) throw Error("Nothing here can reach local programs.");
    this.ports.set(number, port);
    return true;
  }

  /** @param {number} number */
  view(number) {
    return {
      receive: (/** @type {Uint8Array} */ bytes) =>
        void this.webview.postMessage({ type: "message", port: number, bytes }),
      closed: (/** @type {string} */ reason) => {
        this.ports.delete(number);
        void this.webview.postMessage({ type: "closed", port: number, reason });
      },
    };
  }

  /** @param {any} message */
  async answer({ type, id, method, args, port, bytes, count }) {
    switch (type) {
      case "send":
        return this.ports.get(port)?.send(bytes);
      case "ack":
        return this.ports.get(port)?.ack(count);
      case "close":
        this.ports.get(port)?.close();
        return this.ports.delete(port);
      case "call": {
        const calls = {
          pick: this.pick, pickSave: this.pickSave, read: this.read,
          write: this.write, openUrl: this.openUrl, connect: this.connect, share: this.share,
          showSource: this.showSource,
          pickFolder: this.pickFolder, runBuild: this.runBuild, stopBuild: this.stopBuild,
        };
        try {
          const call = /** @type {(...args: any[]) => Promise<any>} */ (calls[/** @type {keyof calls} */ (method)]);
          const value = await call.apply(this, args);
          return this.webview.postMessage({ type: "answer", id, value });
        } catch (e) {
          const error = e instanceof Error ? e.message : String(e);
          return this.webview.postMessage({ type: "answer", id, error });
        }
      }
    }
  }

  /** The sessions of the page go on without it. */
  dispose() {
    for (const port of this.ports.values()) port.close();
    this.ports.clear();
    this.stop?.();
  }
}

/**
 * @param {vscode.ExtensionContext} context
 * @param {((log: vscode.LogOutputChannel) => Helper) | undefined} connect Makes
 *   the way to boards, where there is one.
 */
function start(context, connect) {
  const log = vscode.window.createOutputChannel("Verlet", { log: true });
  const root = context.extensionUri;
  const helper = connect?.(log);
  /** @type {vscode.EventEmitter<Opened>} */
  const opened = new vscode.EventEmitter();
  /** @type {{ panel: vscode.WebviewPanel, host: Host } | undefined} */
  let live;
  /** A recording goes on without its workbench, and the next one may open it.
   * @type {Set<string>} */
  const chosen = new Set();

  /**
   * @param {vscode.WebviewPanel} panel
   * @param {vscode.Memento} settings
   * @param {vscode.Uri | undefined} uri
   * @param {boolean} resume
   * @param {Set<string>} [chosen]
   */
  function show(panel, settings, uri, resume, chosen = new Set()) {
    const { webview } = panel;
    const base = uri ?? vscode.workspace.workspaceFolders?.[0]?.uri ?? root.with({ path: "/" });
    const host = new Host(webview, base, settings, helper, chosen);
    // Set the folders before the page. A later change reloads it.
    webview.options = {
      enableScripts: true,
      localResourceRoots: ["page", "media"].map(name => vscode.Uri.joinPath(root, name)),
    };
    webview.onDidReceiveMessage(async message => {
      if (message.type === "opened") {
        if (message.error) log.error(message.error);
        else log.info(`Opened ${uri?.toString(true) ?? "the workbench"}`);
        opened.fire({ uri, error: message.error });
      } else if (message.type === "ready") {
        // A page that VS Code loads again starts over.
        host.dispose();
        try {
          const file = uri && await host.open(uri);
          await webview.postMessage({ type: "start", file, resume, editor: !!helper });
        } catch (e) {
          await webview.postMessage({ type: "failed", error: e instanceof Error ? e.message : String(e) });
        }
      } else {
        await host.answer(message);
      }
    });
    panel.onDidDispose(() => host.dispose());
    webview.html = html(webview, root);
    return host;
  }

  /** @param {vscode.Uri} [uri] */
  async function workbench(uri) {
    if (live) {
      live.panel.reveal();
      if (uri) await live.panel.webview.postMessage({ type: "open", file: await live.host.open(uri) });
      return;
    }
    const panel = vscode.window.createWebviewPanel(LIVE, "Verlet", vscode.ViewColumn.Active, {
      retainContextWhenHidden: true,
    });
    // Its layout belongs to the project in this window. A session can only be
    // left from an earlier tab if the helper still runs.
    live = { panel, host: show(panel, context.workspaceState, uri, helper?.running ?? false, chosen) };
    panel.onDidDispose(() => live = undefined);
  }

  /** @type {vscode.CustomReadonlyEditorProvider} */
  const provider = {
    openCustomDocument: uri => ({ uri, dispose() {} }),
    resolveCustomEditor({ uri }, panel) {
      show(panel, context.globalState, uri, false);
    },
  };

  context.subscriptions.push(
    log,
    opened,
    { dispose: () => helper?.dispose() },
    vscode.window.registerCustomEditorProvider(REPLAY, provider, {
      // The page holds the playhead and layout. Keep it behind other tabs.
      webviewOptions: { retainContextWhenHidden: true },
      supportsMultipleEditorsPerDocument: true,
    }),
    vscode.commands.registerCommand("verlet.open", () => workbench()),
    vscode.commands.registerCommand("verlet.openFile", async (/** @type {vscode.Uri | undefined} */ uri) => {
      const filters = { "Verlet files": ["mcap", "toml", "elf"] };
      uri ??= (await vscode.window.showOpenDialog({ filters }))?.[0];
      if (!uri) return;
      if (uri.path.endsWith(".mcap")) await vscode.commands.executeCommand("vscode.openWith", uri, REPLAY);
      else await workbench(uri);
    }),
  );
  // The test waits for this event.
  return { onDidOpen: opened.event };
}

exports.start = start;
/** @param {vscode.ExtensionContext} context */
exports.activate = context => start(context, undefined);
