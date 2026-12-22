// Live view of one signal of the session that `verlet serve` relays.
// The page pairs on a same-origin WebSocket at /ws. It then exchanges
// verlet.session.v1 messages, one for each binary WebSocket message.
const byId = id => document.getElementById(id);
const signal = byId("signal");
const rate = byId("rate");
const span = byId("window");
const error = byId("error");
const notice = byId("notice");
const state = byId("state");
const fallback = byId("fallback");
const PAIRING = "verlet.pairing";
let live, chart, socket, retry, ackTimer, memory;
let catalog = 0, received = 0, acked = 0, delay = 500;
let unpaired = "", fatal = "", plot = "", lost = "";

// The pairing code arrives in the fragment, which the browser never sends.
// Keep it in sessionStorage alone so a reload can pair again. A browser that
// blocks storage keeps it for the life of this page.
function pairing() {
  try {
    return sessionStorage.getItem(PAIRING) ?? memory;
  } catch {
    return memory;
  }
}

function remember(code) {
  try {
    sessionStorage.setItem(PAIRING, code);
  } catch {
    memory = code;
  }
}

function forget() {
  memory = undefined;
  try {
    sessionStorage.removeItem(PAIRING);
  } catch {}
}

const fragment = location.hash.slice(1);
if (location.hash) history.replaceState(null, "", location.pathname + location.search);
if (/^[0-9a-f]{32}$/.test(fragment)) remember(fragment);

function show(element, text) {
  element.textContent = text;
  element.hidden = !text;
}

function send() {
  if (socket?.readyState !== WebSocket.OPEN) return;
  for (let message; (message = live.next_outgoing());) socket.send(message);
}

// The gateway stops sending when too many messages wait for this count.
function ack() {
  clearTimeout(ackTimer);
  ackTimer = undefined;
  if (acked === received || socket?.readyState !== WebSocket.OPEN) return;
  acked = received;
  socket.send("ack " + received);
}

function drop() {
  const closing = socket;
  socket = undefined;
  clearTimeout(ackTimer);
  ackTimer = undefined;
  live.disconnect();
  closing?.close();
}

// A message this page cannot follow. Reconnecting would repeat it.
function stop(reason) {
  drop();
  fatal = String(reason).replace(/\.?$/, ". Reload the page to try again.");
}

function connect() {
  retry = undefined;
  const code = pairing();
  if (!code) {
    unpaired = "Open the link that verlet serve prints.";
    return;
  }
  received = acked = 0;
  live.connect();
  // The gateway serves this page at / and the socket beside it at /ws.
  const url = new URL("ws", location.href);
  url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
  const ws = socket = new WebSocket(url);
  ws.binaryType = "arraybuffer";
  ws.onopen = () => {
    ws.send(code);
    send();
  };
  ws.onmessage = ({ data }) => {
    if (ws !== socket || typeof data === "string") return;
    try {
      live.receive(new Uint8Array(data));
    } catch (e) {
      return stop(e);
    }
    // Every binary message counts, starting with the daemon's Welcome.
    received++;
    delay = 500;
    lost = "";
    send();
    if (received - acked >= 8) ack();
    else ackTimer ??= setTimeout(ack, 50);
  };
  ws.onclose = event => {
    if (ws !== socket) return;
    drop();
    if (event.code === 4001) {
      forget();
      unpaired = "The gateway refused the pairing code. Open the link that verlet serve prints.";
      return;
    }
    // A protocol or size violation would repeat on the next socket.
    if (event.code === 1002 || event.code === 1009) {
      fatal = `The gateway closed the connection: ${event.reason || event.code}. Reload the page to try again.`;
      return;
    }
    if (event.reason) lost = event.reason;
    retry = setTimeout(connect, delay);
    delay = Math.min(delay * 2, 5000);
  };
}

function connection() {
  if (fatal) return "Stopped";
  if (unpaired) return "Not paired";
  if (live.ready()) return (live.watching() ? "Live · " : "Connected · ") + live.target();
  if (socket) return live.target() ? "Reconnecting…" : "Connecting…";
  return `Disconnected${lost && ": " + lost}. Retrying…`;
}

// A WebGPU canvas cannot switch to a 2D context, so the fallback has its own.
function drawFallback() {
  if (fallback.hidden) return;
  const canvas = fallback.querySelector("canvas");
  const width = canvas.clientWidth, height = canvas.clientHeight;
  const pixels = [width, height].map(n => Math.round(n * devicePixelRatio));
  if (canvas.width !== pixels[0] || canvas.height !== pixels[1]) [canvas.width, canvas.height] = pixels;
  const ctx = canvas.getContext("2d");
  ctx.setTransform(devicePixelRatio, 0, 0, devicePixelRatio, 0, 0);
  ctx.clearRect(0, 0, width, height);
  ctx.lineWidth = 2;
  ctx.strokeStyle = "#ffbf72";
  ctx.beginPath();
  for (const x of live.gap_x()) {
    ctx.moveTo(x * width, 0.94 * height);
    ctx.lineTo(x * width, height);
  }
  ctx.stroke();
  ctx.strokeStyle = "#7fe8c2";
  ctx.lineCap = "round";
  ctx.beginPath();
  const points = live.trace_xy();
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
    plot = "Plot unavailable. You can still read live values.";
    return;
  }
  fallback.hidden = false;
  new ResizeObserver(drawFallback).observe(fallback);
}

function draw() {
  try {
    chart?.draw_live(live);
  } catch (e) {
    withoutChart(e);
  }
  drawFallback();
}

function frame() {
  requestAnimationFrame(frame);
  if (live.refresh()) render();
}

function updateChoice() {
  const choose = signal.options[0];
  choose.disabled = signal.selectedIndex === 0;
  choose.text = choose.disabled ? "Choose a signal" : "Stop watching";
}

function render() {
  if (catalog !== live.catalog_revision()) {
    catalog = live.catalog_revision();
    signal.replaceChildren(new Option("", ""), ...live.labels().map(name => new Option(name)));
    signal.selectedIndex = (live.selected() ?? -1) + 1;
    updateChoice();
  }
  const hint = unpaired || (catalog || fatal ? "" : "Connecting to the session…");
  byId("hint").textContent = hint;
  byId("empty").hidden = !hint;
  byId("viewer").hidden = !!hint || !catalog;
  state.textContent = connection();
  state.classList.toggle("live", live.watching());
  show(error, fatal || live.error());
  show(notice, [plot, live.notice()].filter(Boolean).join(" "));
  byId("value").textContent = live.readout();
  byId("value").classList.toggle("stale", !live.watching());
  byId("summary").textContent = live.summary();
  byId("axis").textContent = live.axis();
  draw();
}

function watch() {
  const index = signal.selectedIndex - 1;
  // A catalog newer than the list is drawn on the next frame.
  if (!catalog || catalog !== live.catalog_revision()) return;
  updateChoice();
  if (index < 0) live.stop_watching();
  else {
    rate.max = live.max_rate_hz(index);
    rate.value = Math.min(rate.max, Math.max(1, Math.round(rate.valueAsNumber) || 100));
    live.watch(index, rate.valueAsNumber);
  }
  send();
}

signal.onchange = rate.onchange = watch;
span.onchange = () => live.set_window(Number(span.value));

try {
  const wasm = await import("./verlet_web.js");
  await wasm.default();
  live = new wasm.Live();
  connect();
  setInterval(() => {
    live.poll_status();
    send();
  }, 1000);
  requestAnimationFrame(frame);
  try {
    chart = await wasm.mount();
  } catch (e) {
    withoutChart(e);
  }
  render();
} catch (e) {
  state.textContent = "Unavailable";
  show(error, "Could not load the live viewer. " + e);
}
