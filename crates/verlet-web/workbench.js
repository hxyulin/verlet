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

const host = {
  async pick(_title, extensions) {
    const file = await choose(extensions.map(e => `.${e}`).join(","));
    return file && { path: `/${file.name}`, bytes: await bytes(file) };
  },

  // The browser chooses the folder when the file arrives in `write`.
  async pickSave(_title, name) {
    return `/${name}`;
  },

  async read(path) {
    if (path.startsWith(SITE)) return download(path);
    if (!path.startsWith(SETTINGS)) return null;
    const text = localStorage.getItem(path);
    return text === null ? null : new TextEncoder().encode(text);
  },

  async write(path, data) {
    if (path.startsWith(SETTINGS)) {
      localStorage.setItem(path, new TextDecoder().decode(data));
      return;
    }
    const link = document.createElement("a");
    link.href = URL.createObjectURL(new Blob([data]));
    link.download = path.slice(path.lastIndexOf("/") + 1);
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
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
  document.documentElement.dataset.ready = "true";
} catch (error) {
  document.getElementById("workbench").hidden = true;
  const problem = document.getElementById("problem");
  problem.textContent = `Verlet cannot start here. ${error.message ?? error}`;
  problem.hidden = false;
}
