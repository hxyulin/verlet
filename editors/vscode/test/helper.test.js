// Runs a real helper against a service of its own:
//   VERLET=target/debug/verlet node --test editors/vscode/test/helper.test.js
const assert = require("node:assert/strict");
const { mkdtempSync, realpathSync, rmSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const test = require("node:test");
const { Helper } = require("../helper");

process.env.VERLET_DAEMON_ENDPOINT = `vscode-test-${process.pid}`;
const verlet = process.env.VERLET ?? "verlet";

const view = () => {
  let receive, closed;
  const message = new Promise(resolve => receive = resolve);
  const end = new Promise(resolve => closed = resolve);
  return { message, end, handlers: { receive, closed } };
};

test("a view gets the reason why its connection ended", async () => {
  const helper = new Helper(() => verlet, () => {});
  const { end, handlers } = view();
  const port = await helper.open(handlers);
  port.send(new Uint8Array(1 << 20));
  assert.equal(typeof await end, "string");
  assert.equal(helper.running, true);
  helper.dispose();
});

test("frames survive any split of the stream", async () => {
  const { Frames, frame } = require("../helper");
  const taken = [];
  const frames = new Frames((view, kind, payload) => taken.push([view, kind, [...payload]]));
  const bytes = Buffer.concat([frame(1, 1, Uint8Array.of(7, 8)), frame(2, 3), frame(3, 1, new Uint8Array(300))]);
  for (let i = 0; i < bytes.length; i += 3) frames.push(bytes.subarray(i, i + 3));
  frames.push(bytes);
  const once = [[1, 1, [7, 8]], [2, 3, []], [3, 1, Array(300).fill(0)]];
  assert.deepEqual(taken, [...once, ...once]);
});

test("a missing program names the setting", async () => {
  const helper = new Helper(() => "/nowhere/verlet", () => {});
  await assert.rejects(helper.open(view().handlers), /verlet\.cliPath/);
  assert.equal(helper.running, false);
});

test("a build job reads a project, reports a failure and stops", async t => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "verlet-build-")));
  t.after(() => rmSync(dir, { recursive: true }));
  writeFileSync(join(dir, "verlet-build.toml"), `
[presets.wait]
command = ["node", "-e", "setTimeout(Date, 60000)"]
elf = "app.elf"
[presets.fail]
command = ["node", "-e", "console.error('no linker'); process.exit(3)"]
elf = "app.elf"
`);
  const helper = new Helper(() => verlet, () => {});
  const run = job => helper.build(JSON.stringify(job));
  const read = run({ discover: { dir, builder: null } });
  const [recipe, problem] = JSON.parse(await read.done).project;
  assert.equal(problem, null);
  assert.deepEqual(Object.keys(recipe.presets), ["fail", "wait"]);

  const failed = JSON.parse(await run({ build: { ...recipe, name: "fail" } }).done).failed;
  assert.match(failed, /no linker/);

  const waiting = run({ build: { ...recipe, name: "wait" } });
  setTimeout(waiting.stop, 300);
  assert.equal(JSON.parse(await waiting.done).failed, "Build cancelled");
});
