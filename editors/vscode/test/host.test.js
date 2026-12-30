// Answers a page as the extension does, with a fake VS Code:
//   node --test editors/vscode/test/host.test.js
const assert = require("node:assert/strict");
const Module = require("node:module");
const test = require("node:test");

/** The parts of a file URI that the extension uses. */
class Uri {
  constructor(path, authority = "") {
    Object.assign(this, { scheme: "file", authority, path });
  }
  with({ path }) {
    return new Uri(path, this.authority);
  }
  toString() {
    return `${this.scheme}://${this.authority}${this.path}`;
  }
  static joinPath(base, ...names) {
    return new Uri([base.path, ...names].join("/"), base.authority);
  }
}

/** A window whose dialogs answer with `picks` in turn. */
function editor(files, picks, share = "") {
  const commands = new Map(), panels = [];
  const missing = () => Promise.reject(Error("missing"));
  const vscode = {
    Uri,
    ViewColumn: {},
    EventEmitter: class { fire() {} },
    window: {
      createOutputChannel: () => ({ info() {}, error() {} }),
      registerCustomEditorProvider() {},
      showSaveDialog: async () => picks.shift(),
      showOpenDialog: async () => [picks.shift()],
      createWebviewPanel() {
        const gones = [], page = { answers: [], close: () => gones.forEach(gone => gone()) };
        panels.push(page);
        return {
          webview: {
            asWebviewUri: uri => uri.path,
            onDidReceiveMessage: take => page.receive = take,
            postMessage: async message => page.answers.push(message),
          },
          onDidDispose: gone => gones.push(gone),
          reveal() {},
        };
      },
    },
    workspace: {
      isTrusted: true,
      workspaceFolders: [{ uri: new Uri("/c:/project", share) }],
      fs: {
        stat: async uri => files.has(uri.path) ? { mtime: 1, size: 1 } : missing(),
        readFile: async uri => files.get(uri.path) ?? missing(),
      },
    },
    commands: { registerCommand: (name, run) => commands.set(name, run) },
  };
  const load = Module._load;
  Module._load = (name, ...rest) => name === "vscode" ? vscode : load(name, ...rest);
  delete require.cache[require.resolve("../extension")];
  const { start } = require("../extension");
  Module._load = load;
  const open = async uri => {
    await commands.get(uri ? "verlet.openFile" : "verlet.open")(uri);
    const page = panels.at(-1);
    page.call = async (method, ...args) => {
      await page.receive({ type: "call", id: 1, method, args });
      const { value, error } = page.answers.at(-1);
      if (error) throw Error(error);
      return value;
    };
    return page;
  };
  return { start, open };
}

const context = () => ({
  extensionUri: new Uri("/extension"),
  workspaceState: { get() {} },
  globalState: { get() {} },
  subscriptions: [],
});

test("the next workbench opens a recording that the last one started", async () => {
  const files = new Map(), run = "/c:/captures/run.mcap";
  const { start, open } = editor(files, [new Uri(run)]);
  start(context(), undefined);
  const first = await open();
  assert.deepEqual(await first.call("pickSave", "Record", "run.mcap", ["mcap"]), { path: run, exists: false });
  files.set(run, Uint8Array.of(7));
  files.set("/c:/captures/other.mcap", Uint8Array.of(8));
  first.close();
  const next = await open();
  assert.notEqual(next, first);
  assert.deepEqual(await next.call("read", run), Uint8Array.of(7));
  assert.equal(await next.call("read", "/c:/captures/other.mcap"), null);
});

test("a build gets the paths of Windows, and the page gets those of a URI", async () => {
  const files = new Map([["/C:/project/app.elf", Uint8Array.of(9)]]), jobs = [];
  const answers = [
    { project: [{ dir: "C:/project", output: "app.elf" }, null] },
    { built: { path: "\\\\?\\C:\\project\\app.elf" } },
  ];
  const { start, open } = editor(files, [new Uri("/c:/project")]);
  start(context(), () => ({
    build(job) {
      jobs.push(JSON.parse(job));
      return { done: Promise.resolve(JSON.stringify(answers.shift())), stop() {} };
    },
    dispose() {},
  }));
  const page = await open();
  const dir = await page.call("pickFolder", "Project");
  const found = JSON.parse(await page.call("runBuild", JSON.stringify({ discover: { dir, builder: null } })));
  assert.deepEqual(jobs[0], { discover: { dir: "c:/project", builder: null } });
  assert.deepEqual(found.project, [{ dir: "/C:/project", output: "app.elf" }, null]);
  const { built } = JSON.parse(await page.call("runBuild", JSON.stringify({ build: { dir: "/home/me", output: "/C:/out.elf" } })));
  assert.deepEqual(jobs[1], { build: { dir: "/home/me", output: "C:/out.elf" } });
  assert.deepEqual(await page.call("read", built.path), Uint8Array.of(9));
});

test("a chosen file on one share gives no access to its namesake on another", async () => {
  const files = new Map([["/a/run.mcap", Uint8Array.of(7)]]);
  const { start, open } = editor(files, [new Uri("/a/run.mcap", "one")], "one");
  start(context(), undefined);
  const first = await open();
  assert.deepEqual(await first.call("pickSave", "Copy", "run.mcap", []), { path: "/a/run.mcap", exists: true });
  first.close();
  const next = await open(new Uri("/b/bench.toml", "two"));
  assert.equal(await next.call("read", "/a/run.mcap"), null);
  next.close();
  const back = await open();
  assert.deepEqual(await back.call("read", "/a/run.mcap"), Uint8Array.of(7));
});

test("the next workbench reads a document that the last one opened, but not its folder", async () => {
  const files = new Map([["/w/bench.toml", Uint8Array.of(1)], ["/w/other.toml", Uint8Array.of(2)]]);
  const { start, open } = editor(files, []);
  start(context(), undefined);
  const first = await open(new Uri("/w/bench.toml"));
  await first.receive({ type: "ready" });
  assert.deepEqual(await first.call("read", "/w/other.toml"), Uint8Array.of(2));
  first.close();
  const next = await open();
  assert.deepEqual(await next.call("read", "/w/bench.toml"), Uint8Array.of(1));
  assert.equal(await next.call("read", "/w/other.toml"), null);
});

test("a file on another machine or share is refused", async () => {
  const { start, open } = editor(new Map(), [new Uri("/share/run.mcap", "server")]);
  start(context(), undefined);
  await assert.rejects((await open()).call("pickSave", "Record", "run.mcap", []), /drive share/);
});
