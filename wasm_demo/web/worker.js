import init, { Player } from "./pkg/fluidsynth_rs_wasm.js";

const BLOCK = 4096;

let player = null;
let sampleRate = 48000;
let accept = 0;
const block = new Float32Array(BLOCK * 2);
let chain = Promise.resolve();

self.onmessage = (event) => {
  const data = event.data;
  chain = chain.then(() => handle(data)).catch((err) => {
    self.postMessage({
      type: "error",
      message: err && err.message ? err.message : String(err),
    });
  });
};

async function handle(msg) {
  if (msg.type === "init") {
    await init();
    sampleRate = msg.sampleRate;
    player = new Player(sampleRate);
    self.postMessage({ type: "ready", sampleRate });
    return;
  }
  if (!player) {
    self.postMessage({ type: "error", message: "The synthesizer is not ready." });
    return;
  }
  if (msg.type === "load") {
    accept = 0;
    const font = player.load_soundfont(new Uint8Array(msg.sf2));
    const notes = new Uint32Array(player.load_midi(new Uint8Array(msg.midi)));
    self.postMessage({
      type: "loaded",
      generation: msg.generation,
      font,
      events: player.events(),
      scoreEnd: player.score_end(),
      sampleRate,
      notes: notes.buffer,
    }, [notes.buffer]);
    return;
  }
  if (msg.type === "start") {
    player.rewind();
    accept = msg.playId;
    self.postMessage({ type: "started", playId: msg.playId });
    return;
  }
  if (msg.type === "stop") {
    accept = 0;
    player.rewind();
    return;
  }
  if (msg.type === "pull") {
    if (msg.playId !== accept) {
      self.postMessage({ type: "dropped", playId: msg.playId });
      return;
    }
    const clock = player.sample_clock();
    player.render(block);
    const until = player.score_end();
    const voices = player.active_voices();
    const now = player.sample_clock();
    const copy = block.slice();
    self.postMessage({
      type: "block",
      playId: msg.playId,
      buffer: copy.buffer,
      frames: BLOCK,
      clock,
      until,
      voices,
    }, [copy.buffer]);
    const finished = now > until && voices === 0;
    const capped = now > until + sampleRate * 8;
    if (finished || capped) {
      accept = 0;
      self.postMessage({ type: "ended", playId: msg.playId });
    }
  }
}
