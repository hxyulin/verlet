// The workbench on a website. Files come from the browser's file chooser and
// leave as downloads. Settings stay in this browser.
import init, { workbench } from "./verlet_web.js";

const SETTINGS = "/.verlet/";
// Files of this site, by their address beside the page.
const SITE = "/site/";

async function download(path) {
  const answer = await fetch(new URL(path.slice(SITE.length), document.baseURI));
  return answer.ok ? new Uint8Array(await answer.arrayBuffer()) : null;
}

function choose(accept) {
  return new Promise(resolve => {
    const input = document.createElement("input");
    input.type = "file";
    input.accept = accept;
    input.onchange = () => resolve(input.files[0] ?? null);
    input.oncancel = () => resolve(null);
    input.click();
  });
}

const bytes = async file => new Uint8Array(await file.arrayBuffer());

// `verlet serve` puts a pairing code in the fragment, which the browser never
// sends. sessionStorage keeps it, so that a reload can pair again.
const PAIRING = "verlet.pairing";

function pairing() {
  const code = location.hash.slice(1);
  if (/^[0-9a-f]{32}$/.test(code)) {
    history.replaceState(null, "", location.pathname + location.search);
    try {
      sessionStorage.setItem(PAIRING, code);
    } catch {}
    return code;
  }
  try {
    return sessionStorage.getItem(PAIRING);
  } catch {
    return null;
  }
}

const code = pairing();

// One session message for each binary WebSocket message. The gateway waits once
// too many are out, so `ack` counts those the workbench has taken.
function gateway(receive, closed) {
  const url = new URL("ws", location.href);
  url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  const socket = new WebSocket(url);
  socket.binaryType = "arraybuffer";
  let received = 0, acked = 0, timer, open = true;
  const ack = () => {
    clearTimeout(timer);
    timer = undefined;
    if (acked === received || socket.readyState !== WebSocket.OPEN) return;
    acked = received;
    socket.send(`ack ${received}`);
  };
  const close = () => {
    open = false;
    clearTimeout(timer);
    socket.close();
  };
  return new Promise((resolve, reject) => {
    socket.onopen = () => {
      socket.send(code);
      resolve({ send: bytes => socket.send(bytes), close });
    };
    socket.onmessage = ({ data }) => {
      if (!open || typeof data === "string") return;
      receive(new Uint8Array(data));
      received++;
      if (received - acked >= 8) ack();
      else timer ??= setTimeout(ack, 50);
    };
    socket.onclose = event => {
      if (event.code === 4001) sessionStorage.removeItem(PAIRING);
      reject(Error("The gateway refused the connection. Open the link that verlet serve prints."));
      if (open) closed();
    };
  });
}

// A gateway already has a board. Any other page opens a port of its own.
const serial = !code && "serial" in navigator;
let worker;
const lines = new Set();
// The last recording, so that the workbench can open it after the download.
let recorded;

// The service in a worker of this page. It holds the port.
function device(receive, closed) {
  if (!worker) {
    worker = new Worker(new URL("device.js", import.meta.url), { type: "module" });
    worker.onerror = event => {
      worker.terminate();
      worker = undefined;
      for (const lost of lines) lost(event.message || "The serial worker did not start");
      lines.clear();
    };
  }
  const { port1: line, port2: far } = new MessageChannel();
  lines.add(closed);
  line.onmessage = ({ data }) => {
    if (data.file) {
      recorded = data;
      save(data.path, data.file);
    } else if (lines.has(closed)) receive(data);
  };
  worker.postMessage(far, [far]);
  return {
    send: bytes => line.postMessage(bytes),
    close() {
      lines.delete(closed);
      line.postMessage(null);
    },
  };
}

addEventListener("beforeunload", event => {
  if (lines.size) event.preventDefault();
});

function save(path, data) {
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([data]));
  link.download = path.slice(path.lastIndexOf("/") + 1);
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
}

const host = {
  serial,
  editor: false,

  async connect(receive, closed) {
    if (code) return gateway(receive, closed);
    return serial ? device(receive, closed) : null;
  },

  async choosePort() {
    let chosen;
    try {
      chosen = await navigator.serial.requestPort();
    } catch (error) {
      if (error.name === "NotFoundError") return null;
      throw error;
    }
    const { ports, only } = await import("./ports.js");
    const named = await ports();
    for (const [name, same] of named) if (same.includes(chosen) && only(named, name)) return name;
    throw Error("The browser no longer lists this port.");
  },

  async pick(_title, extensions) {
    const file = await choose(extensions.map(e => `.${e}`).join(","));
    return file && { path: `/${file.name}`, bytes: await bytes(file) };
  },

  // The browser chooses the folder when the file arrives in `write`. It never
  // replaces a file there.
  async pickSave(_title, name) {
    return { path: `/${name}`, exists: false };
  },

  async read(path) {
    if (path.startsWith(SITE)) return download(path);
    if (path === recorded?.path) return recorded.file;
    if (!path.startsWith(SETTINGS)) return null;
    const text = localStorage.getItem(path);
    return text === null ? null : new TextEncoder().encode(text);
  },

  async write(path, data) {
    if (path.startsWith(SETTINGS)) {
      localStorage.setItem(path, new TextDecoder().decode(data));
      return;
    }
    save(path, data);
  },

  openUrl(url) {
    window.open(url, "_blank", "noopener");
  },
};

try {
  await init();
  const bench = await workbench("workbench", host);
  addEventListener("dragover", event => event.preventDefault());
  addEventListener("drop", async event => {
    event.preventDefault();
    const file = event.dataTransfer.files[0];
    if (file) await bench.open(`/${file.name}`, await bytes(file));
  });
  const open = new URLSearchParams(location.search).get("file");
  if (open) {
    const data = await download(SITE + open);
    if (!data) throw Error(`This site has no ${open}.`);
    await bench.open(SITE + open, data);
  }
  if (code) await bench.watch();
  document.documentElement.dataset.ready = "true";
} catch (error) {
  document.getElementById("workbench").hidden = true;
  const problem = document.getElementById("problem");
  problem.textContent = `Verlet cannot start here. ${error.message ?? error}`;
  problem.hidden = false;
}
