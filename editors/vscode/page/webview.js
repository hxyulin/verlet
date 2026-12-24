// The workbench in a VS Code webview. The extension opens files, keeps the
// settings and carries session messages. This side only asks for them.
import init, { workbench } from "../media/verlet_web.js";

const vscode = acquireVsCodeApi();
const calls = new Map(), ports = new Map();
let next = 0;

function call(method, ...args) {
  return new Promise((resolve, reject) => {
    calls.set(++next, { resolve, reject });
    vscode.postMessage({ type: "call", id: next, method, args });
  });
}

// A connection of the extension, as the workbench expects it.
async function open(method, receive, closed) {
  const port = ++next;
  let received = 0, acked = 0, timer;
  const ack = () => {
    clearTimeout(timer);
    timer = undefined;
    if (acked === received || !ports.has(port)) return;
    acked = received;
    vscode.postMessage({ type: "ack", port, count: received });
  };
  // Messages can arrive before the answer to this call.
  ports.set(port, {
    receive(bytes) {
      receive(bytes);
      received++;
      if (received - acked >= 8) ack();
      else timer ??= setTimeout(ack, 50);
    },
    closed,
  });
  try {
    if (!await call(method, port)) return null;
  } catch (error) {
    ports.delete(port);
    throw error;
  }
  return {
    send: bytes => vscode.postMessage({ type: "send", port, bytes }),
    close() {
      clearTimeout(timer);
      if (ports.delete(port)) vscode.postMessage({ type: "close", port });
    },
  };
}

const host = {
  pick: (title, extensions) => call("pick", title, extensions),
  pickSave: (title, name, extensions) => call("pickSave", title, name, extensions),
  read: path => call("read", path),
  write: (path, bytes) => call("write", path, bytes),
  editor: false,
  pickFolder: title => call("pickFolder", title),
  runBuild: job => call("runBuild", job),
  stopBuild: () => void call("stopBuild"),
  showSource: (path, line) => void call("showSource", path, line),
  openUrl: url => void call("openUrl", url),

  connect: (receive, closed) => open("connect", receive, closed),
  share: (receive, closed) => open("share", receive, closed),
};

const started = new Promise((resolve, reject) => {
  addEventListener("message", ({ data }) => {
    switch (data.type) {
      case "start":
        return resolve(data);
      case "failed":
        return reject(Error(data.error));
      case "answer": {
        const { resolve, reject } = calls.get(data.id);
        calls.delete(data.id);
        return "error" in data ? reject(Error(data.error)) : resolve(data.value);
      }
      case "message":
        return ports.get(data.port)?.receive(data.bytes);
      case "closed": {
        const port = ports.get(data.port);
        ports.delete(data.port);
        return port?.closed(data.reason);
      }
    }
  });
});

try {
  vscode.postMessage({ type: "ready" });
  const [{ file, resume, editor }] = await Promise.all([started, init()]);
  host.editor = editor;
  const bench = await workbench("workbench", host);
  const follow = () => bench.setDark(!/vscode-(high-contrast-)?light/.test(document.body.className));
  follow();
  new MutationObserver(follow).observe(document.body, { attributeFilter: ["class"] });
  addEventListener("message", ({ data }) => {
    if (data.type === "open") bench.open(data.file.path, data.file.bytes).catch(console.error);
  });
  if (file) await bench.open(file.path, file.bytes);
  else if (resume) bench.resume();
  vscode.postMessage({ type: "opened" });
} catch (error) {
  const reason = String(error.message ?? error);
  document.getElementById("workbench").hidden = true;
  const problem = document.getElementById("problem");
  problem.textContent = `Verlet cannot start here. ${reason}`;
  problem.hidden = false;
  vscode.postMessage({ type: "opened", error: reason });
}
