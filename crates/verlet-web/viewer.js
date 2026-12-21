const byId = id => document.getElementById(id);
const open = byId("open");
const file = byId("file");
const example = byId("example");
const signal = byId("signal");
const play = byId("play");
const speed = byId("speed");
const seek = byId("seek");
const error = byId("error");
const notice = byId("notice");
const seconds = us => (us / 1e6).toFixed(6) + " s";
let replay, chart, Replay, frame, start;

function stop() {
  cancelAnimationFrame(frame);
  frame = undefined;
  play.textContent = "Play";
}

function showError(reason) {
  error.textContent = String(reason);
  error.hidden = false;
}

function withoutChart(reason) {
  byId("chart").hidden = true;
  notice.textContent = "Plot unavailable. You can still inspect recorded values. " + reason;
  notice.hidden = false;
  chart?.free();
  chart = undefined;
}

function display(us) {
  seek.value = Math.round(us);
  const time = seek.valueAsNumber;
  seek.setAttribute("aria-valuetext", seconds(time));
  byId("time").textContent = seconds(time) + " / " + seconds(replay.duration_us());
  byId("value").textContent = replay.readout(time);
  try {
    chart?.draw(replay, time);
  } catch (e) {
    withoutChart(e);
  }
}

function tick() {
  const elapsed = (performance.now() - start) * 1000 * Number(speed.value);
  display(elapsed);
  if (elapsed >= replay.duration_us()) stop();
  else frame = requestAnimationFrame(tick);
}

function resumeFromCursor() {
  start = performance.now() - seek.valueAsNumber / (1000 * Number(speed.value));
}

speed.onchange = resumeFromCursor;
play.onclick = () => {
  if (frame !== undefined) return stop();
  if (seek.valueAsNumber >= replay.duration_us()) display(0);
  resumeFromCursor();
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
  display(seek.valueAsNumber);
};

async function load(source) {
  stop();
  error.hidden = true;
  open.disabled = example.disabled = true;
  try {
    if (!source) {
      const response = await fetch("./example.mcap");
      if (!response.ok) throw Error("Could not open the bundled example.");
      source = await response.blob();
    }
    if (source.size > 128 * 1024 * 1024) throw Error("Choose a recording up to 128 MiB.");
    const next = new Replay(new Uint8Array(await source.arrayBuffer()));
    stop();
    replay?.free();
    replay = next;
    signal.replaceChildren(...replay.labels().map(name => new Option(name)));
    byId("fileName").textContent = source.name || "Example · Motor telemetry";
    byId("summary").textContent = replay.summary();
    byId("empty").hidden = true;
    byId("viewer").hidden = false;
    seek.max = replay.duration_us();
    speed.value = source.name ? "1" : "0.01";
    seek.disabled = play.disabled = replay.duration_us() === 0;
    display(0);
    signal.focus();
  } catch (e) {
    showError(e);
  } finally {
    open.disabled = example.disabled = false;
  }
}

open.onclick = () => file.click();
file.onchange = () => {
  if (file.files.length) load(file.files[0]);
  file.value = "";
};
example.onclick = () => load();

try {
  const wasm = await import("./verlet_web.js");
  await wasm.default();
  Replay = wasm.Replay;
  open.disabled = example.disabled = false;
  try {
    chart = await wasm.mount();
    if (replay) display(seek.valueAsNumber);
  } catch (e) {
    withoutChart(e);
  }
} catch (e) {
  showError("Could not load the replay viewer. " + e);
}
