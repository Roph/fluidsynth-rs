#!/bin/sh
# Build the browser player and write wasm_demo/web/pkg.
# Serve the page with:
#   python3 -m http.server -d wasm_demo/web 8080
set -eu
cd "$(dirname "$0")/.."
cargo build --release --target wasm32-unknown-unknown \
  --manifest-path wasm_demo/Cargo.toml \
  --target-dir target/wasm-demo
wasm-bindgen --target web --out-dir wasm_demo/web/pkg --out-name fluidsynth_rs_wasm \
  target/wasm-demo/wasm32-unknown-unknown/release/fluidsynth_rs_wasm.wasm
mkdir -p wasm_demo/web/fonts
ln -sfn ../../../fonts/FluidR3_GM.sf2 wasm_demo/web/fonts/FluidR3_GM.sf2
ln -sfn ../../../fonts/FluidR3_GM-COPYING wasm_demo/web/fonts/FluidR3_GM-COPYING
