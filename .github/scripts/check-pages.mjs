// Exercise the packaged viewer without a probe or GPU.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const root = resolve(process.argv[2] ?? "target/pages");
const read = name => readFileSync(resolve(root, name));
const home = read("index.html").toString();
assert.doesNotMatch(home, /<script\b|\.wasm\b|<link[^>]+preload/i);
assert.match(home, /href="\.\/app\/"/);
assert.match(home, /href="\.\/app\/#example"/);
for (const file of ["live.html", "live.js"]) {
  assert.ok(!existsSync(resolve(root, "app", file)), `Live asset on the public site: ${file}`);
}

// A project site is mounted under /verlet/, not at the origin root.
for (const path of ["index.html", "app/index.html"]) {
  const page = new URL(path, "https://example.org/verlet/");
  for (const [, ref] of read(path).toString().matchAll(/(?:src|href)="([^"]+)"/g)) {
    const url = new URL(ref, page);
    if (url.origin !== page.origin) continue;
    assert.ok(url.pathname.startsWith("/verlet/"), ref);
    const file = url.pathname.slice("/verlet/".length);
    read(url.pathname.endsWith("/") ? file + "index.html" : file);
  }
}

const { initSync, Live, Replay } = await import(pathToFileURL(resolve(root, "app/verlet_web.js")));
initSync({ module: read("app/verlet_web_bg.wasm") });
// The CLI embeds this same module. Check the browser's first binary message.
const live = new Live();
live.connect();
assert.ok(Buffer.from(live.next_outgoing()).includes("verlet.session.v1"));
assert.equal(live.next_outgoing(), undefined);
live.free();
const replay = new Replay(read("app/example.mcap"));
assert.match(replay.labels()[0], /motor\.state\.speed/);
assert.ok(replay.duration_us() > 10_000_000);
assert.equal(replay.readout(2_810_000), "11.530958");
assert.ok(replay.trace_xy().length > 0);
console.log(replay.summary());
replay.free();
