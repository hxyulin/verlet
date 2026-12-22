// The page around the viewer's canvas: Wasm boot, the file chooser, dropped
// files, the canvas size and the color scheme. The viewer draws everything
// else. A browser without WebGPU gets a plain page that replays one signal.
const byId = id => document.getElementById(id);
const file = byId("file");
const LIMIT = 128 * 1024 * 1024;
// The mounted viewer, or the plain page with the same methods.
let view;
let latest = 0;

// Read a chosen file, or the bundled PI demo, in this browser.
async function load(source) {
  const request = ++latest;
  const name = source?.name ?? "pi-gain-step.mcap";
  try {
    view.opening(name);
    const blob = source ?? await fetch("./example.mcap").then(response => {
      if (!response.ok) throw Error("The server did not return the bundled example.");
      return response.blob();
    });
    if (blob.size > LIMIT) throw Error("The viewer opens recordings up to 128 MiB.");
    const bytes = new Uint8Array(await blob.arrayBuffer());
    if (request !== latest) return;
    if (source) view.open(name, bytes);
    else view.open_example(bytes);
  } catch (e) {
    if (request === latest) view.fail(`Could not open ${name}. ${e.message ?? e}`);
  }
}

file.onchange = () => {
  if (file.files.length) load(file.files[0]);
  file.value = "";
};
addEventListener("dragover", e => e.preventDefault());
addEventListener("drop", e => {
  e.preventDefault();
  const dropped = e.dataTransfer?.files[0];
  if (dropped && view) load(dropped);
});

// One signal over the whole recording on a 2D canvas. A WebGPU canvas cannot
// switch to a 2D context, so this page has its own.
function plain({ Replay, example_bytes }) {
  const [signal, play, speed, seek] = ["signal", "play", "speed", "seek"].map(byId);
  const plot = byId("plot");
  const canvas = plot.querySelector("canvas");
  const seconds = us => (us / 1e6).toFixed(6) + " s";
  let replay, frame, start;

  function draw() {
    if (!replay) return;
    const width = canvas.clientWidth, height = canvas.clientHeight;
    canvas.width = Math.round(width * devicePixelRatio);
    canvas.height = Math.round(height * devicePixelRatio);
    const ctx = canvas.getContext("2d");
    if (!ctx) return;
    ctx.scale(devicePixelRatio, devicePixelRatio);
    ctx.strokeStyle = getComputedStyle(plot).getPropertyValue("--trace");
    ctx.lineWidth = 1.5;
    ctx.beginPath();
    const points = replay.trace_xy();
    let lifted = true;
    for (let i = 0; i < points.length; i += 2) {
      // A NaN pair separates two runs.
      if (Number.isNaN(points[i])) {
        lifted = true;
        continue;
      }
      const x = points[i] * width, y = (0.9 - points[i + 1] * 0.8) * height;
      if (lifted) ctx.moveTo(x, y);
      ctx.lineTo(x, y);
      lifted = false;
    }
    ctx.stroke();
  }

  function display(us) {
    seek.value = Math.round(us);
    const time = seek.valueAsNumber;
    seek.setAttribute("aria-valuetext", seconds(time));
    byId("time").textContent = seconds(time) + " / " + seconds(replay.duration_us());
    byId("value").textContent = signal.length ? replay.readout(time) : "";
    byId("cursor").style.left = 100 * time / Math.max(1, replay.duration_us()) + "%";
  }

  function stop() {
    cancelAnimationFrame(frame);
    frame = undefined;
    play.textContent = "Play";
  }

  function tick() {
    const elapsed = (performance.now() - start) * 1000 * Number(speed.value);
    display(elapsed);
    if (elapsed >= replay.duration_us()) stop();
    else frame = requestAnimationFrame(tick);
  }

  const resume = () => {
    start = performance.now() - seek.valueAsNumber / (1000 * Number(speed.value));
  };

  function show(name, bytes, at) {
    const next = new Replay(bytes);
    stop();
    replay?.free();
    replay = next;
    signal.replaceChildren(...replay.labels().map(label => new Option(label)));
    signal.disabled = !signal.length;
    byId("name").textContent = name;
    byId("summary").textContent = replay.summary();
    seek.max = replay.duration_us();
    speed.value = "1";
    seek.disabled = play.disabled = replay.duration_us() === 0;
    draw();
    display(at);
  }

  speed.onchange = resume;
  play.onclick = () => {
    if (frame !== undefined) return stop();
    if (seek.valueAsNumber >= replay.duration_us()) display(0);
    resume();
    play.textContent = "Pause";
    frame = requestAnimationFrame(tick);
  };
  seek.oninput = () => {
    stop();
    display(seek.valueAsNumber);
  };
  signal.onchange = () => {
    replay.select(signal.selectedIndex);
    byId("summary").textContent = replay.summary();
    draw();
    display(seek.valueAsNumber);
  };
  byId("open").onclick = () => file.click();
  byId("example").onclick = () => load();
  new ResizeObserver(draw).observe(plot);
  byId("app").hidden = true;
  byId("plain").hidden = false;

  const status = text => {
    byId("summary").textContent = text;
  };
  return {
    opening: name => status(`Opening ${name}…`),
    fail: status,
    open(name, bytes) {
      try {
        show(name, bytes, 0);
      } catch (e) {
        status(`Could not open ${name}. ${e}`);
      }
    },
    // Start at the speed peak that the homepage marks.
    open_example: bytes => show("pi-gain-step.mcap", bytes, 2_810_000),
    example(name) {
      const bytes = example_bytes(name);
      if (bytes) show(name === "tasks" ? "tasks.mcap" : "tasks-and-watches.mcap", bytes, 0);
    },
  };
}

try {
  const wasm = await import("./verlet_web.js");
  await wasm.default();
  const canvas = byId("app");
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const page = {
    pick: () => file.click(),
    // The viewer calls these while it handles a click. It takes the file
    // once that click has returned.
    example: () => setTimeout(load),
    home: () => location.assign("../"),
  };
  try {
    view = await wasm.start(page, dark.matches);
    new ResizeObserver(() => view.resize(canvas.clientWidth, canvas.clientHeight)).observe(canvas);
    dark.onchange = () => view.set_dark(dark.matches);
    canvas.focus();
  } catch (e) {
    console.warn("WebGPU viewer unavailable", e);
    view = plain(wasm);
  }
  byId("boot").hidden = true;
  // #example fetches the PI demo. #tasks and #mixed ship inside the viewer.
  const route = () => {
    const hash = location.hash.slice(1);
    if (hash === "example") load();
    else if (hash === "tasks" || hash === "mixed") {
      ++latest;
      view.example(hash);
    }
  };
  addEventListener("hashchange", route);
  route();
} catch (e) {
  byId("boot").textContent = "Could not load the replay viewer. " + e;
}
