const BLOCK = 4096;
const KEYBOARD = 64;
const RULER = 28;
const TARGET_AHEAD = 0.45;

const CHANNEL_COLORS = [
  "#e07a3d", "#d4a017", "#7d9a4a", "#3f8f7a",
  "#3d7ea6", "#6a78c2", "#8e5ea2", "#c45c74",
  "#d97b6c", "#c4a574", "#8faf6a", "#5aa8a0",
  "#6a9bc3", "#7e8cc4", "#b07cbc", "#d48a9a",
];

const HOSTED_FONT = {
  label: "Fluid R3 GM",
  fileName: "FluidR3_GM.sf2",
  url: "fonts/FluidR3_GM.sf2",
};

const sf2Input = document.querySelector("#sf2");
const sf2Choice = document.querySelector("#sf2-choice");
const midiInput = document.querySelector("#midi");
const librarySelect = document.querySelector("#library");
const libraryName = document.querySelector("#library-name");
const sf2Name = document.querySelector("#sf2-name");
const midiName = document.querySelector("#midi-name");
const playButton = document.querySelector("#play");
const stopButton = document.querySelector("#stop");
const volume = document.querySelector("#volume");
const statusEl = document.querySelector("#status");
const canvas = document.querySelector("#roll");
const ctx2d = canvas.getContext("2d");

const hostedPlaceholder = {
  name: HOSTED_FONT.fileName,
  size: 0,
  lastModified: 0,
  hosted: true,
};

let sf2File = hostedPlaceholder;
let uploadedFile = null;
let hostedFile = null;
let hostedAbort = null;
let fontChoice = "fluidr3";
let midiFile = null;
let libraryPieces = [];
let libraryAbort = null;
let audioCtx = null;
let gain = null;
let worker = null;
let sampleRate = 48000;
let notes = [];
let scoreEnd = 0;
let fontLabel = "";
let eventCount = 0;
let mode = "empty";
let playId = 0;
let playing = false;
let playbackDone = false;
let inflight = 0;
let chainStart = null;
let timeline = [];
let timelineEndFrame = 0;
let lastVoices = 0;
let loadGeneration = 0;
let readyWait = null;
let viewSeconds = 12;
let viewOrigin = 0;
let dragging = false;
let dragX = 0;
let loadedKey = "";

sf2Choice.addEventListener("change", () => {
  if (sf2Choice.value === "upload") {
    sf2Input.click();
    return;
  }
  if (sf2Choice.value !== "fluidr3") cancelHostedDownload();
  fontChoice = sf2Choice.value;
  applySoundFont();
  onFilesChanged();
});

sf2Input.addEventListener("change", () => {
  const file = sf2Input.files[0] || null;
  if (!file) {
    sf2Choice.value = fontChoice;
    return;
  }
  cancelHostedDownload();
  uploadedFile = file;
  const chosen = sf2Choice.querySelector('option[value="chosen"]');
  chosen.hidden = false;
  chosen.textContent = file.name;
  sf2Choice.value = "chosen";
  fontChoice = "chosen";
  applySoundFont();
  onFilesChanged();
});

sf2Input.addEventListener("cancel", () => {
  sf2Choice.value = fontChoice;
});

midiInput.addEventListener("change", () => {
  midiFile = midiInput.files[0] || null;
  midiName.textContent = midiFile ? midiFile.name : "Or open a file";
  if (midiFile) {
    librarySelect.value = "";
    libraryName.textContent = "Choose a piece…";
  }
  onFilesChanged();
});

librarySelect.addEventListener("change", () => {
  const piece = libraryPieces.find((item) => item.file === librarySelect.value);
  if (!piece) return;
  loadLibraryPiece(piece).catch((err) => {
    if (err && err.name === "AbortError") return;
    showError(err);
  });
});

playButton.addEventListener("click", () => { play().catch(showError); });
stopButton.addEventListener("click", () => stopPlayback("Stopped."));
volume.addEventListener("input", () => {
  if (gain) gain.gain.value = Number(volume.value);
});

canvas.addEventListener("wheel", (event) => {
  event.preventDefault();
  const factor = event.deltaY > 0 ? 1.12 : 0.89;
  viewSeconds = Math.min(90, Math.max(3, viewSeconds * factor));
}, { passive: false });

canvas.addEventListener("pointerdown", (event) => {
  if (playing) return;
  dragging = true;
  dragX = event.clientX;
  canvas.setPointerCapture(event.pointerId);
});

canvas.addEventListener("pointermove", (event) => {
  if (!dragging) return;
  const width = Math.max(1, canvas.clientWidth - KEYBOARD);
  const dx = event.clientX - dragX;
  dragX = event.clientX;
  viewOrigin = Math.max(0, viewOrigin - dx * (viewSeconds / width));
});

canvas.addEventListener("pointerup", () => { dragging = false; });
canvas.addEventListener("pointercancel", () => { dragging = false; });

window.addEventListener("keydown", (event) => {
  if (event.code !== "Space" || event.repeat) return;
  if (event.target instanceof HTMLInputElement || event.target instanceof HTMLButtonElement) return;
  event.preventDefault();
  if (playing) stopPlayback("Stopped.");
  else play().catch(showError);
});

window.addEventListener("resize", draw);
requestAnimationFrame(frame);

function soundFontLabel() {
  if (fontChoice === "fluidr3") return HOSTED_FONT.label;
  return sf2File ? sf2File.name : "Choose a file…";
}

function applySoundFont() {
  if (fontChoice === "chosen" && uploadedFile) sf2File = uploadedFile;
  else if (fontChoice === "fluidr3") sf2File = hostedFile || hostedPlaceholder;
  else sf2File = null;
  sf2Name.textContent = soundFontLabel();
}

function cancelHostedDownload() {
  if (hostedAbort) {
    hostedAbort.abort();
    hostedAbort = null;
  }
}

function onFilesChanged() {
  stopPlayback("");
  notes = [];
  scoreEnd = 0;
  loadedKey = "";
  viewOrigin = 0;
  applySoundFont();
  if (!sf2File || !midiFile) {
    mode = "empty";
    playButton.disabled = true;
    const missing = !sf2File && !midiFile
      ? "Choose a SoundFont and a MIDI file."
      : !sf2File
        ? `MIDI: ${midiFile.name}. A SoundFont is still needed.`
        : "SoundFont: " + soundFontLabel() + ". Choose a piano piece, or open a MIDI file.";
    setStatus(missing);
    return;
  }
  beginLoad().catch(showError);
}

async function ensureAudio() {
  if (worker) return;
  audioCtx = new AudioContext();
  gain = audioCtx.createGain();
  gain.gain.value = Number(volume.value);
  gain.connect(audioCtx.destination);
  sampleRate = audioCtx.sampleRate;
  worker = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
  worker.onmessage = onWorker;
  worker.onerror = (event) => showError(event.message || "The synthesizer worker failed.");
  await new Promise((resolve, reject) => {
    readyWait = { resolve, reject };
    worker.postMessage({ type: "init", sampleRate });
  });
}

async function resolveSoundFont(generation) {
  if (fontChoice !== "fluidr3") return sf2File;
  if (hostedFile) return hostedFile;
  cancelHostedDownload();
  const controller = new AbortController();
  hostedAbort = controller;
  setStatus(`Downloading ${HOSTED_FONT.label}…`);
  let response;
  try {
    response = await fetch(HOSTED_FONT.url, { signal: controller.signal });
  } catch (err) {
    if (controller.signal.aborted || generation !== loadGeneration) return null;
    throw err;
  }
  if (generation !== loadGeneration) return null;
  if (!response.ok) {
    throw new Error(`Could not download ${HOSTED_FONT.label} (${response.status}). Choose a SoundFont file instead.`);
  }
  const total = Number(response.headers.get("content-length")) || 0;
  const reader = response.body.getReader();
  const chunks = [];
  let received = 0;
  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    if (generation !== loadGeneration) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
    received += value.byteLength;
    if (total) {
      const pct = Math.min(100, Math.round((received / total) * 100));
      setStatus(`Downloading ${HOSTED_FONT.label}… ${pct}%`);
    }
  }
  const file = new File(chunks, HOSTED_FONT.fileName, { type: "application/octet-stream" });
  hostedFile = file;
  hostedAbort = null;
  return file;
}

async function beginLoad() {
  const generation = ++loadGeneration;
  mode = "loading";
  playButton.disabled = true;
  stopButton.disabled = true;
  const font = await resolveSoundFont(generation);
  if (!font || generation !== loadGeneration) return;
  sf2File = font;
  const heavy = sf2File.size > 400 * 1024 * 1024
    ? " This bank is over 400 MB and may run out of memory."
    : "";
  setStatus(`Loading ${soundFontLabel()} and ${midiFile.name}…${heavy}`);
  await ensureAudio();
  if (generation !== loadGeneration) return;
  const sf2 = await sf2File.arrayBuffer();
  const midi = await midiFile.arrayBuffer();
  if (generation !== loadGeneration) return;
  worker.postMessage({ type: "load", generation, sf2, midi }, [sf2, midi]);
}

async function play() {
  if (!sf2File || !midiFile || playing || mode === "loading") return;
  await ensureAudio();
  if (audioCtx.state === "suspended") await audioCtx.resume();
  const key = `${sf2File.name}:${sf2File.size}:${sf2File.lastModified}:${midiFile.name}:${midiFile.size}:${midiFile.lastModified}`;
  if (loadedKey !== key) await beginLoad();
  if (mode !== "ready" && mode !== "finished") return;
  stopSources();
  playId += 1;
  playing = true;
  playbackDone = false;
  inflight = 0;
  chainStart = null;
  timeline = [];
  timelineEndFrame = 0;
  lastVoices = 0;
  playButton.disabled = true;
  stopButton.disabled = false;
  mode = "playing";
  worker.postMessage({ type: "start", playId });
}

function stopPlayback(message) {
  playId += 1;
  playing = false;
  playbackDone = false;
  inflight = 0;
  chainStart = null;
  timeline = [];
  timelineEndFrame = 0;
  lastVoices = 0;
  viewOrigin = 0;
  stopSources();
  if (worker) worker.postMessage({ type: "stop" });
  stopButton.disabled = true;
  playButton.disabled = !(sf2File && midiFile && loadedKey);
  if (message) {
    mode = loadedKey ? "ready" : "empty";
    setStatus(message);
  }
}

function onWorker(event) {
  const msg = event.data;
  if (msg.type === "ready") {
    readyWait?.resolve();
    readyWait = null;
    return;
  }
  if (msg.type === "error") {
    mode = "empty";
    playing = false;
    playButton.disabled = !(sf2File && midiFile);
    stopButton.disabled = true;
    showError(msg.message);
    return;
  }
  if (msg.type === "loaded") {
    if (msg.generation !== loadGeneration) return;
    notes = unpack(new Uint32Array(msg.notes));
    scoreEnd = msg.scoreEnd;
    sampleRate = msg.sampleRate;
    fontLabel = msg.font;
    eventCount = msg.events;
    loadedKey = `${sf2File.name}:${sf2File.size}:${sf2File.lastModified}:${midiFile.name}:${midiFile.size}:${midiFile.lastModified}`;
    mode = "ready";
    playButton.disabled = false;
    const seconds = scoreEnd / sampleRate;
    setStatus(`${midiFile.name} · ${fontLabel} · ${notes.length} notes, ${eventCount} events · ${formatTime(seconds)}`);
    draw();
    return;
  }
  if (msg.playId !== playId) return;
  if (msg.type === "dropped") {
    inflight = Math.max(0, inflight - 1);
    return;
  }
  if (msg.type === "started") {
    kick();
    return;
  }
  if (msg.type === "block") {
    inflight = Math.max(0, inflight - 1);
    schedule(msg);
    lastVoices = msg.voices;
    refreshPlayStatus();
    draw();
    kick();
    return;
  }
  if (msg.type === "ended") {
    playing = false;
    playbackDone = true;
    inflight = 0;
    playButton.disabled = false;
    stopButton.disabled = true;
    mode = "finished";
  }
}

function kick() {
  if (!playing || !audioCtx) return;
  const ahead = chainStart === null ? 0 : chainStart - audioCtx.currentTime;
  const pending = inflight * (BLOCK / sampleRate);
  if (ahead + pending < TARGET_AHEAD && inflight < 6) {
    inflight += 1;
    worker.postMessage({ type: "pull", playId });
  }
}

function schedule(msg) {
  const data = new Float32Array(msg.buffer);
  const frames = msg.frames;
  const buffer = audioCtx.createBuffer(2, frames, sampleRate);
  const left = buffer.getChannelData(0);
  const right = buffer.getChannelData(1);
  for (let i = 0; i < frames; i += 1) {
    left[i] = data[i * 2];
    right[i] = data[i * 2 + 1];
  }
  const duration = frames / sampleRate;
  if (chainStart === null || chainStart < audioCtx.currentTime + 0.02) {
    chainStart = audioCtx.currentTime + 0.06;
  }
  const startAt = chainStart;
  const source = audioCtx.createBufferSource();
  source.buffer = buffer;
  source.connect(gain);
  source.start(startAt);
  source.onended = () => source.disconnect();
  timeline.push({ time: startAt, frame: msg.clock });
  timelineEndFrame = msg.clock + frames;
  chainStart = startAt + duration;
  const now = audioCtx.currentTime;
  while (timeline.length > 2 && timeline[1].time < now) timeline.shift();
}

function stopSources() {
  if (!gain) return;
  gain.disconnect();
  const fresh = audioCtx.createGain();
  fresh.gain.value = Number(volume.value);
  fresh.connect(audioCtx.destination);
  gain = fresh;
}

function currentFrame() {
  if (!audioCtx || timeline.length === 0) return 0;
  const now = audioCtx.currentTime;
  if (playbackDone && chainStart !== null && now >= chainStart) return timelineEndFrame;
  let hit = null;
  for (const entry of timeline) {
    if (entry.time <= now) hit = entry;
    else break;
  }
  if (!hit) return 0;
  return Math.max(0, hit.frame + (now - hit.time) * sampleRate);
}

function unpack(packed) {
  const notes = [];
  for (let i = 0; i + 2 < packed.length; i += 3) {
    const word = packed[i + 2];
    notes.push({
      start: packed[i],
      end: packed[i + 1],
      key: word & 0xff,
      channel: (word >> 8) & 0xff,
      velocity: (word >> 16) & 0xff,
    });
  }
  return notes;
}

function tick() {
  if (playing || playbackDone) refreshPlayStatus();
  if (playing) kick();
  draw();
}

function frame() {
  tick();
  requestAnimationFrame(frame);
}

function audioIsMoving() {
  return playing || (playbackDone && audioCtx && chainStart !== null && audioCtx.currentTime < chainStart);
}

function refreshPlayStatus() {
  const now = currentFrame() / sampleRate;
  const total = scoreEnd / sampleRate;
  const voices = lastVoices > 0 ? ` · ${lastVoices} voices` : "";
  const label = audioIsMoving() ? "Playing" : "Finished";
  setStatus(`${label} ${formatTime(now)} / ${formatTime(total)}${voices}`);
}

function draw() {
  const cssWidth = canvas.clientWidth;
  const cssHeight = canvas.clientHeight;
  const scale = window.devicePixelRatio || 1;
  const width = Math.max(1, Math.floor(cssWidth * scale));
  const height = Math.max(1, Math.floor(cssHeight * scale));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
  }
  ctx2d.setTransform(scale, 0, 0, scale, 0, 0);
  ctx2d.fillStyle = "#12110e";
  ctx2d.fillRect(0, 0, cssWidth, cssHeight);
  if (notes.length === 0) {
    ctx2d.fillStyle = "#b3a894";
    ctx2d.font = "16px Palatino, Georgia, serif";
    ctx2d.fillText("The piano roll appears here after a SoundFont and a MIDI file load.", 24, 48);
    return;
  }

  let low = 127;
  let high = 0;
  for (const note of notes) {
    low = Math.min(low, note.key);
    high = Math.max(high, note.key);
  }
  const span = Math.max(24, high - low + 1);
  const mid = (low + high) / 2;
  low = Math.max(0, Math.floor(mid - span / 2));
  high = Math.min(127, low + span - 1);
  low = Math.max(0, high - span + 1);

  const rollTop = RULER;
  const rollHeight = Math.max(1, cssHeight - rollTop);
  const rollWidth = Math.max(1, cssWidth - KEYBOARD);
  const follow = audioIsMoving();
  const playhead = follow ? currentFrame() : (playbackDone ? timelineEndFrame : 0);
  const windowStart = follow ? playhead / sampleRate - viewSeconds * 0.2 : viewOrigin;
  const startFrame = windowStart * sampleRate;
  const endFrame = (windowStart + viewSeconds) * sampleRate;

  ctx2d.fillStyle = "#1a1713";
  ctx2d.fillRect(KEYBOARD, rollTop, rollWidth, rollHeight);
  const lane = rollHeight / (high - low + 1);
  for (let key = low; key <= high; key += 1) {
    const y = rollTop + (high - key) * lane;
    const black = isBlack(key);
    ctx2d.fillStyle = black ? "#16130f" : "#221e18";
    ctx2d.fillRect(KEYBOARD, y, rollWidth, lane);
    ctx2d.fillStyle = black ? "#14110e" : "#e7dcc8";
    ctx2d.fillRect(0, y, black ? KEYBOARD * 0.62 : KEYBOARD, Math.max(1, lane));
    if (key % 12 === 0) {
      ctx2d.fillStyle = "#5c5348";
      ctx2d.fillRect(KEYBOARD, y, rollWidth, 1);
      ctx2d.fillStyle = "#1a120c";
      ctx2d.font = "11px sans-serif";
      ctx2d.fillText(noteName(key), 6, y + Math.min(lane, 12));
    }
  }

  for (const note of notes) {
    if (note.end < startFrame || note.start > endFrame) continue;
    if (note.key < low || note.key > high) continue;
    const x = KEYBOARD + ((note.start - startFrame) / (endFrame - startFrame)) * rollWidth;
    const w = Math.max(2, ((note.end - note.start) / (endFrame - startFrame)) * rollWidth);
    const y = rollTop + (high - note.key) * lane + 1;
    const sounding = playhead >= note.start && playhead < note.end;
    ctx2d.globalAlpha = 0.45 + 0.55 * (note.velocity / 127);
    ctx2d.fillStyle = CHANNEL_COLORS[note.channel & 15];
    ctx2d.fillRect(x, y, w, Math.max(1, lane - 2));
    if (sounding) {
      ctx2d.globalAlpha = 1;
      ctx2d.strokeStyle = "#f6efe4";
      ctx2d.strokeRect(x + 0.5, y + 0.5, Math.max(1, w - 1), Math.max(1, lane - 3));
    }
    ctx2d.globalAlpha = 1;
  }

  const playX = KEYBOARD + ((playhead - startFrame) / (endFrame - startFrame)) * rollWidth;
  ctx2d.strokeStyle = "#e25b2a";
  ctx2d.lineWidth = 2;
  ctx2d.beginPath();
  ctx2d.moveTo(playX, 0);
  ctx2d.lineTo(playX, cssHeight);
  ctx2d.stroke();

  ctx2d.fillStyle = "#1c1914";
  ctx2d.fillRect(KEYBOARD, 0, rollWidth, RULER);
  ctx2d.fillStyle = "#b3a894";
  ctx2d.font = "12px sans-serif";
  const step = viewSeconds > 30 ? 5 : 1;
  const firstTick = Math.ceil(windowStart / step) * step;
  for (let second = firstTick; second < windowStart + viewSeconds; second += step) {
    if (second < 0) continue;
    const x = KEYBOARD + ((second - windowStart) / viewSeconds) * rollWidth;
    ctx2d.fillRect(x, RULER - 8, 1, 8);
    ctx2d.fillText(formatTime(second), x + 4, 16);
  }
  ctx2d.fillStyle = "#e7dcc8";
  ctx2d.fillText(formatTime(Math.max(0, playhead / sampleRate)), 8, 18);
}

function isBlack(key) {
  const pitch = key % 12;
  return pitch === 1 || pitch === 3 || pitch === 6 || pitch === 8 || pitch === 10;
}

function noteName(key) {
  return `C${Math.floor(key / 12) - 1}`;
}

function formatTime(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) seconds = 0;
  const whole = Math.floor(seconds);
  const minutes = Math.floor(whole / 60);
  const secs = whole % 60;
  return `${minutes}:${String(secs).padStart(2, "0")}`;
}

function setStatus(text) {
  statusEl.textContent = text;
}

async function loadCatalog() {
  const response = await fetch("midi/library.json");
  if (!response.ok) {
    throw new Error(`Could not load the piano library (${response.status}). Open a MIDI file instead.`);
  }
  const catalog = await response.json();
  libraryPieces = Array.isArray(catalog.pieces) ? catalog.pieces : [];
  const groups = new Map();
  for (const piece of libraryPieces) {
    if (!piece || !piece.file || !piece.composer) continue;
    if (!groups.has(piece.composer)) groups.set(piece.composer, []);
    groups.get(piece.composer).push(piece);
  }
  const placeholder = document.createElement("option");
  placeholder.value = "";
  placeholder.textContent = "Choose a piece…";
  librarySelect.replaceChildren(placeholder);
  for (const [composer, pieces] of groups) {
    const group = document.createElement("optgroup");
    group.label = composer;
    for (const piece of pieces) {
      const option = document.createElement("option");
      option.value = piece.file;
      const duration = Number.isFinite(piece.seconds) ? ` · ${formatTime(piece.seconds)}` : "";
      option.textContent = `${piece.title}${duration}`;
      group.append(option);
    }
    librarySelect.append(group);
  }
}

async function loadLibraryPiece(piece) {
  if (libraryAbort) libraryAbort.abort();
  const controller = new AbortController();
  libraryAbort = controller;
  libraryName.textContent = piece.title;
  midiInput.value = "";
  setStatus(`Downloading ${piece.composer} — ${piece.title}…`);
  const response = await fetch(piece.file, { signal: controller.signal });
  if (!response.ok) {
    throw new Error(`Could not download ${piece.title} (${response.status}).`);
  }
  const bytes = await response.arrayBuffer();
  if (controller.signal.aborted) return;
  midiFile = new File([bytes], `${piece.composer} — ${piece.title}.mid`, { type: "audio/midi" });
  midiName.textContent = "Or open a file";
  onFilesChanged();
}

loadCatalog().catch(showError);

function showError(err) {
  const message = err && err.message ? err.message : String(err);
  mode = loadedKey ? "ready" : "empty";
  playing = false;
  playButton.disabled = !(sf2File && midiFile);
  stopButton.disabled = true;
  setStatus(message);
}

setInterval(tick, 80);
