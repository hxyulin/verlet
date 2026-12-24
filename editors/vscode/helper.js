// @ts-check
// The connection to `verlet host --stdio`, which runs on the machine of this
// extension host and joins any number of views to the Verlet service.
// `crates/verlet-cli/src/host.rs` describes the frames. Uses Node, so
// vscode.dev never loads it.
const { spawn } = require("node:child_process");

const OPEN = 0, MESSAGE = 1, ACK = 2, CLOSE = 3, SHARE = 4;
const HEADER = 5;

/** @typedef {{ receive(bytes: Uint8Array): void, closed(reason: string): void }} View */
/** @typedef {{ send(bytes: Uint8Array): void, ack(count: number): void, close(): void }} Port */

/**
 * @param {string} command
 * @param {NodeJS.ErrnoException} error
 */
function unstarted(command, error) {
  return error.code === "ENOENT"
    ? `Cannot find ${command}. Install the Verlet command line, or set verlet.cliPath.`
    : `Cannot start ${command}. ${error.message}`;
}

/**
 * @param {number} view
 * @param {number} kind
 * @param {Uint8Array} payload
 */
function frame(view, kind, payload = new Uint8Array()) {
  const bytes = Buffer.alloc(4 + HEADER + payload.length);
  bytes.writeUInt32LE(HEADER + payload.length, 0);
  bytes.writeUInt32LE(view, 4);
  bytes[8] = kind;
  bytes.set(payload, 4 + HEADER);
  return bytes;
}

/** Calls `take` with each whole frame of a stream. */
class Frames {
  /** @param {(view: number, kind: number, payload: Buffer) => void} take */
  constructor(take) {
    this.take = take;
    /** @type {Buffer[]} */
    this.chunks = [];
    this.held = 0;
    this.need = 4;
  }

  /** @param {Buffer} chunk */
  push(chunk) {
    this.chunks.push(chunk);
    this.held += chunk.length;
    if (this.held < this.need) return;
    let bytes = Buffer.concat(this.chunks);
    while (bytes.length >= 4) {
      this.need = 4 + bytes.readUInt32LE(0);
      if (bytes.length < this.need) break;
      this.take(bytes.readUInt32LE(4), bytes[8], bytes.subarray(4 + HEADER, this.need));
      bytes = bytes.subarray(this.need);
      this.need = 4;
    }
    this.chunks = [bytes];
    this.held = bytes.length;
  }
}

class Helper {
  /**
   * @param {() => string} command The `verlet` program to start.
   * @param {(text: string) => void} log
   */
  constructor(command, log) {
    this.command = command;
    this.log = log;
    /** @type {Map<number, View>} */
    this.views = new Map();
    this.next = 0;
    /** @type {Promise<import("node:child_process").ChildProcessWithoutNullStreams> | undefined} */
    this.child = undefined;
  }

  get running() {
    return this.child !== undefined;
  }

  start() {
    const command = this.command();
    const child = spawn(command, ["host", "--stdio"], { windowsHide: true });
    const frames = new Frames((number, kind, payload) => {
      const view = this.views.get(number);
      // A webview takes only a plain array as bytes.
      if (kind === MESSAGE) view?.receive(new Uint8Array(payload));
      if (kind === CLOSE && view) {
        this.views.delete(number);
        view.closed(JSON.parse(payload.toString()).message);
      }
    });
    child.stdout.on("data", chunk => frames.push(chunk));
    child.stderr.setEncoding("utf8").on("data", text => this.log(text.trimEnd()));
    // A write to a process that just ended also reports here.
    child.stdin.on("error", error => this.log(error.message));
    const ended = (/** @type {string} */ reason) => {
      if (this.child !== started) return;
      this.child = undefined;
      const views = [...this.views.values()];
      this.views.clear();
      for (const view of views) view.closed(reason);
    };
    /** @type {typeof this.child} */
    const started = new Promise((resolve, reject) => {
      child.once("spawn", () => resolve(child));
      child.once("error", error => {
        const reason = unstarted(command, error);
        ended(reason);
        reject(Error(reason));
      });
    });
    child.once("exit", code => ended(`The Verlet helper ended with code ${code}.`));
    this.child = started;
    return started;
  }

  /**
   * Connect a view to the service.
   * @param {View} view
   */
  open(view) {
    return this.join(view, OPEN);
  }

  /**
   * Let local programs ask a view for its state.
   * @param {View} view
   */
  share(view) {
    return this.join(view, SHARE);
  }

  /**
   * @param {View} view
   * @param {number} kind
   * @returns {Promise<Port>}
   */
  async join(view, kind) {
    const { stdin } = await (this.child ?? this.start());
    const number = this.next++;
    this.views.set(number, view);
    stdin.write(frame(number, kind));
    return {
      send: bytes => void stdin.write(frame(number, MESSAGE, bytes)),
      ack: count => {
        const payload = Buffer.alloc(8);
        payload.writeBigUInt64LE(BigInt(count));
        stdin.write(frame(number, ACK, payload));
      },
      close: () => {
        if (this.views.delete(number)) stdin.write(frame(number, CLOSE));
      },
    };
  }

  /**
   * Run one build job in its own process. `stop` cancels it.
   * @param {string} job
   */
  build(job) {
    const command = this.command();
    const child = spawn(command, ["host", "--build"], { windowsHide: true });
    let output = "", problem = "";
    child.stdout.setEncoding("utf8").on("data", text => output += text);
    child.stderr.setEncoding("utf8").on("data", text => problem += text);
    child.stdin.on("error", error => this.log(error.message));
    child.stdin.write(`${job}\n`);
    /** @type {Promise<string>} */
    const done = new Promise((resolve, reject) => {
      child.once("error", error => reject(Error(unstarted(command, error))));
      child.once("close", code => {
        if (code === 0) resolve(output);
        else reject(Error(problem.trim() || `The Verlet helper ended with code ${code}.`));
      });
    });
    return { done, stop: () => void child.stdin.end() };
  }

  /** The helper ends with its input, and so do the sessions of this window. */
  dispose() {
    this.child?.then(child => child.stdin.end(), () => {});
  }
}

module.exports = { Helper, Frames, frame };
