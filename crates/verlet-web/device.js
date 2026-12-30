// The Verlet service of a page that opens serial ports itself. A worker keeps
// its timers while the page is in the background, so the board stays connected.
import init, { Device } from "./verlet_web.js";
import { ports, only } from "./ports.js";

const WRITE_TIMEOUT = 500;
// The browser drops received bytes once this many wait.
const BUFFER = 64 * 1024;
// A service that falls this far behind has lost its board anyway.
const BACKLOG = 1024 * 1024;

const ready = init();
// Ports that still close, with the end of that.
const closing = new Map();

const after = (ms, run) => {
  const timer = setTimeout(run, ms);
  return () => clearTimeout(timer);
};

// One open port. Received bytes wait here until the service reads them.
class Line {
  #port; #reader; #writer; #failure; #wake; #pumped;
  #chunks = [];
  #held = 0;
  #open = true;

  constructor(port) {
    this.#port = port;
    this.#writer = port.writable.getWriter();
    this.#pumped = this.#pump();
  }

  async #pump() {
    // A parity, framing or overrun error ends the stream, and the port offers
    // a new one. A lost device leaves none.
    while (this.#open && this.#port.readable) {
      this.#reader = this.#port.readable.getReader();
      try {
        for (;;) {
          const { value, done } = await this.#reader.read();
          if (done) break;
          this.#held += value.length;
          if (this.#held > BACKLOG) {
            // Old samples are no use, and a silent gap would look like data.
            this.#chunks = [];
            this.#open = false;
            throw Error("This page fell behind the serial port");
          }
          this.#chunks.push(value);
          this.#wake?.();
        }
      } catch (error) {
        this.#failure = error;
      } finally {
        this.#reader.releaseLock();
      }
    }
    this.#failure ??= Error("The port closed");
    this.#open = false;
    this.#wake?.();
  }

  async read(ms) {
    if (!this.#chunks.length && this.#open) {
      await new Promise(resolve => {
        const cancel = after(ms, resolve);
        this.#wake = () => { cancel(); resolve(); };
      });
      this.#wake = undefined;
    }
    if (this.#chunks.length) {
      const chunk = this.#chunks.shift();
      this.#held -= chunk.length;
      return chunk;
    }
    if (!this.#open) throw this.#failure;
    return null;
  }

  async write(bytes) {
    let cancel;
    const late = new Promise((_, reject) => {
      cancel = after(WRITE_TIMEOUT, () => reject(Error("The port takes no data")));
    });
    try {
      await Promise.race([this.#writer.write(bytes), late]);
    } finally {
      cancel();
    }
  }

  close() {
    this.#open = false;
    const port = this.#port;
    const end = (async () => {
      await this.#reader?.cancel().catch(() => {});
      await this.#pumped;
      await this.#writer.abort().catch(() => {});
      this.#writer.releaseLock();
      await port.close().catch(() => {});
      closing.delete(port);
    })();
    closing.set(port, end);
  }
}

async function open(path, baudRate) {
  const port = only(await ports(), path);
  if (!port) throw Error(`This site may not use ${path}. Choose the port again.`);
  await closing.get(port);
  await port.open({ baudRate, bufferSize: BUFFER });
  return new Line(port);
}

// Each connection of the page brings its own channel.
onmessage = async ({ data: page }) => {
  await ready;
  const device = new Device({
    open,
    ports: async () => [...(await ports()).keys()],
    send: message => page.postMessage(message, [message.buffer]),
    save: (path, file) => page.postMessage({ path, file }, [file.buffer]),
    random: () => crypto.getRandomValues(new Uint8Array(16)),
  });
  page.onmessage = ({ data }) => {
    if (data) device.receive(data);
    else device.free();
  };
};
