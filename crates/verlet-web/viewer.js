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
const fallback = byId("fallback");
const seconds = us => (us / 1e6).toFixed(6) + " s";
let replay, chart, tasks, Replay, mountTasks, frame, start;

function stop() {
  cancelAnimationFrame(frame);
  frame = undefined;
  play.textContent = "Play";
}

function showError(reason) {
  error.textContent = String(reason);
  error.hidden = false;
}

// Draw the same reduced trace once per selection or resize. Only the cursor
// moves during playback. A WebGPU canvas cannot switch to a 2D context.
function drawFallback() {
  if (!replay || !signal.length || fallback.hidden) return;
  const canvas = fallback.querySelector("canvas");
  const width = canvas.clientWidth, height = canvas.clientHeight;
  canvas.width = Math.round(width * devicePixelRatio);
  canvas.height = Math.round(height * devicePixelRatio);
  const ctx = canvas.getContext("2d");
  ctx.scale(devicePixelRatio, devicePixelRatio);
  ctx.strokeStyle = "#7fe8c2";
  ctx.lineCap = "round";
  ctx.lineWidth = 2;
  ctx.beginPath();
  const points = replay.trace_xy();
  let startRun = true;
  for (let i = 0; i < points.length; i += 2) {
    if (Number.isNaN(points[i])) {
      startRun = true;
      continue;
    }
    const x = points[i] * width, y = (0.9 - points[i + 1] * 0.8) * height;
    if (startRun) ctx.moveTo(x, y);
    ctx.lineTo(x, y);
    startRun = false;
  }
  ctx.stroke();
}

function withoutChart(reason) {
  byId("chart").hidden = true;
  console.warn("WebGPU unavailable", reason);
  chart?.free();
  chart = undefined;
  if (!fallback.querySelector("canvas").getContext("2d")) {
    notice.textContent = "Plot unavailable. You can still inspect recorded values.";
    notice.hidden = false;
    return;
  }
  fallback.hidden = false;
  new ResizeObserver(drawFallback).observe(fallback);
  drawFallback();
  if (replay) display(seek.valueAsNumber);
}

// The task timeline has no Canvas 2D fallback. Signals keep working.
function withoutTasks(reason) {
  console.warn("Task timeline unavailable", reason);
  tasks?.free();
  tasks = undefined;
  showTasks();
}

const TASKS_NOTICE = "The task timeline needs WebGPU. Open this recording in the desktop app to see its tasks.";

function showTasks() {
  const traced = Boolean(replay?.has_tasks());
  byId("tasks").hidden = !traced || !tasks;
  // Leave a notice about the plot in place.
  const missing = traced && !tasks;
  if (missing) notice.textContent = TASKS_NOTICE;
  if (missing || notice.textContent === TASKS_NOTICE) notice.hidden = !missing;
}

function display(us, newFile = false) {
  seek.value = Math.round(us);
  const time = seek.valueAsNumber;
  seek.setAttribute("aria-valuetext", seconds(time));
  byId("time").textContent = seconds(time) + " / " + seconds(replay.duration_us());
  byId("value").textContent = replay.readout(time);
  if (!fallback.hidden) byId("cursor").style.left = 100 * time / Math.max(1, replay.duration_us()) + "%";
  // On a file change, let hidden canvases release the previous recording.
  try {
    if (signal.length || newFile) chart?.draw(replay, time);
  } catch (e) {
    withoutChart(e);
  }
  try {
    if (replay.has_tasks() || newFile) tasks?.draw(replay, time);
  } catch (e) {
    withoutTasks(e);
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
  drawFallback();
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
    // Signal-only recordings need just one RXUI canvas and GPU device.
    if (next.has_tasks() && !tasks) {
      try {
        tasks = await mountTasks();
      } catch (e) {
        withoutTasks(e);
      }
    }
    stop();
    replay?.free();
    replay = next;
    signal.replaceChildren(...replay.labels().map(name => new Option(name)));
    byId("fileName").textContent = source.name || "PI demo · Motor speed";
    byId("summary").textContent = replay.summary();
    // A file can hold signals, a task trace or both.
    byId("signals").hidden = !signal.length;
    byId("taskSummary").textContent = signal.length ? replay.task_summary() : "";
    showTasks();
    byId("empty").hidden = true;
    byId("viewer").hidden = false;
    seek.max = replay.duration_us();
    speed.value = "1";
    seek.disabled = play.disabled = replay.duration_us() === 0;
    drawFallback();
    // Start the bundled example at the speed peak highlighted on the homepage.
    display(source.name ? 0 : 2_810_000, true);
    (signal.length ? signal : play).focus();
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
  mountTasks = wasm.mount_tasks;
  byId("loading").hidden = true;
  if (location.hash === "#example") await load();
  else open.disabled = example.disabled = false;
  try {
    chart = await wasm.mount();
    if (replay) display(seek.valueAsNumber);
  } catch (e) {
    withoutChart(e);
  }
} catch (e) {
  byId("loading").hidden = true;
  showError("Could not load the replay viewer. " + e);
}
