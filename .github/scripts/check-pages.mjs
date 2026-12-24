// Exercise the packaged viewer without a probe or GPU.
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { Script } from "node:vm";

const root = resolve(process.argv[2] ?? "target/pages");
const read = name => readFileSync(resolve(root, name));
const home = read("index.html").toString();
assert.match(read("app/verlet_web.js").toString(), /SIL Open Font License, Version 1\.1/);
// The homepage cursor runs inline. Loading it must not fetch the app or recording.
assert.doesNotMatch(home, /<script\b[^>]*\bsrc\s*=|\.wasm\b|<link[^>]+preload/i);
for (const [, source] of home.matchAll(/<script>([\s\S]*?)<\/script>/gi)) {
  assert.doesNotMatch(source, /\b(?:fetch|import)\s*\(/);
  new Script(source, { filename: "index.html" });
}
assert.match(home, /href="\.\/app\/"/);
assert.match(home, /href="\.\/app\/#example"/);
assert.match(home, /href="\.\/docs\/">Docs</);
assert.match(home, /id="download" href="#install"/);
assert.match(home, /id="install"/);
assert.match(home, /href="\.\/docs\/install\.html"/);
// Keep the published version independent of the next development version.
const version = home.match(/href="https:\/\/github\.com\/hxyulin\/verlet\/releases\/tag\/v([^"]+)"/)?.[1];
assert.ok(version, "Missing release link");
const downloads = text => new Set(Array.from(
  text.matchAll(/https:\/\/github\.com\/hxyulin\/verlet\/releases\/download\/[^\s")]+/g), m => m[0]));
const desktop = downloads(home);
assert.equal(desktop.size, 5);
const readme = readFileSync(new URL("../../README.md", import.meta.url), "utf8");
assert.deepEqual(downloads(readme), desktop);
const command = "cargo binstall verlet --version " + version;
assert.ok(home.replaceAll(/<\/?span>/g, "").includes(command));
assert.ok(readme.includes(command));
const player = home.match(/<video\b[^>]+>/)?.[0] ?? "";
assert.match(player, /\bpreload="none"/);
assert.doesNotMatch(player, /\bautoplay\b/i);
assert.match(player, /\bsrc="\.\/trailer\.mp4"/);
const movie = read("trailer.mp4");
assert.ok(movie.length < 16 * 1024 * 1024, "Keep the trailer under 16 MiB");
assert.equal(movie.toString("ascii", 4, 8), "ftyp");
assert.ok(movie.indexOf("moov") > 0 && movie.indexOf("moov") < movie.indexOf("mdat"));
const chapters = [...home.matchAll(/data-start="([^"]+)"/g)].map(m => Number(m[1]));
assert.equal(chapters[0], 0);
assert.ok(chapters.length > 1 && chapters.slice(1).every((t, i) => t > chapters[i]));
for (const file of ["live.html", "live.js"]) {
  assert.ok(!existsSync(resolve(root, "app", file)), `Live asset on the public site: ${file}`);
}

// A project site is mounted under /verlet/, not at the origin root.
const viewerOnly = process.argv.includes("--viewer-only");
const pages = ["index.html", "app/index.html"];
if (!viewerOnly) {
  const docs = readdirSync(resolve(root, "docs"));
  assert.ok(docs.some(file => file.startsWith("searchindex-")), "Missing docs search index");
  const overview = read("docs/index.html").toString();
  assert.match(overview, /href="install\.html">Install Verlet</);
  assert.match(overview, /href="desktop\.html#find-a-live-signal"/);
  const install = read("docs/install.html").toString();
  assert.ok(install.includes(command));
  const assets = downloads(install);
  assert.equal(assets.size, 11);
  for (const url of desktop) assert.ok(assets.has(url), "Missing download " + url);
  for (const url of assets) assert.ok(url.includes("/download/v" + version + "/"), url);
  for (const format of [".dmg", ".app.zip", ".AppImage", ".deb", ".exe"]) {
    assert.ok(install.includes(format), `Missing desktop package instructions for ${format}`);
  }
  pages.push(...docs.filter(file => file.endsWith(".html") && file !== "404.html")
    .map(file => "docs/" + file));
}
const ids = new Map();
for (const path of pages) {
  const page = new URL(path, "https://example.org/verlet/");
  for (const [, ref] of read(path).toString().matchAll(/\s(?:src|href|poster|data-guide)="([^"]+)"/g)) {
    const url = new URL(ref, page);
    if (url.origin !== page.origin) continue;
    assert.ok(url.pathname.startsWith("/verlet/"), ref);
    let file = url.pathname.slice("/verlet/".length);
    if (viewerOnly && file.startsWith("docs/")) continue;
    if (file.endsWith("/")) file += "index.html";
    assert.ok(existsSync(resolve(root, file)), `${path} links to missing ${file}`);
    if (file.startsWith("docs/") && url.hash && file.endsWith(".html")) {
      if (!ids.has(file)) {
        ids.set(file, new Set(Array.from(read(file).toString().matchAll(/\sid="([^"]+)"/g), m => m[1])));
      }
      assert.ok(ids.get(file).has(decodeURIComponent(url.hash.slice(1))), `${path} links to missing ${ref}`);
    }
  }
}

const { initSync, Live, Replay, App, start, mount } = await import(pathToFileURL(resolve(root, "app/verlet_web.js")));
initSync({ module: read("app/verlet_web_bg.wasm") });
// The replay page mounts one view on one canvas. The live client mounts its chart.
assert.equal(read("app/index.html").toString().match(/<canvas\b[^>]*\bid="app"/g)?.length, 1);
assert.match(read("app/viewer.js").toString(), /\bwasm\.start\(page\b/);
assert.equal(typeof start, "function");
assert.equal(typeof mount, "function");
for (const method of ["open", "open_example", "example", "opening", "fail", "resize", "set_dark"]) {
  assert.equal(typeof App.prototype[method], "function", method);
}
// The CLI embeds this same module. Check the browser's first binary message.
const live = new Live();
live.connect();
assert.ok(Buffer.from(live.next_outgoing()).includes("verlet.session.v1"));
assert.equal(live.next_outgoing(), undefined);
live.free();
const replay = new Replay(read("app/example.mcap"));
assert.match(replay.labels()[0], /motor\.state\.speed/);
assert.ok(replay.duration_us() > 10_000_000);
assert.ok(replay.trace_xy().length > 0);
console.log(replay.summary());
// The homepage aligns trials 1 and 3 at the step. Its initial cursor is
// 640 ms into each trial. Keep the example link and both gains in sync.
const times = [2_810_000, 7_025_000];
const atCursor = () => times.map(us => replay.readout(us));
const speeds = atCursor();
assert.deepEqual(speeds, ["11.530958", "9.99964"]);
for (const [i, id] of ["a", "b"].entries()) {
  assert.ok(home.includes(`id="${id}">${Number(speeds[i]).toFixed(2)}<`), "Wrong initial speed on " + id);
}
replay.select(replay.labels().findIndex(label => label.includes("motor.state.trial_kp")));
assert.deepEqual(atCursor(), ["0.5", "1.8"]);
replay.free();
