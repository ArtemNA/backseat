#!/bin/sh
# Builds the chat's engine for the page into web/pkg. Needs the wasm32-unknown-unknown target
# and wasm-bindgen-cli of the version below (cargo install wasm-bindgen-cli --version ... --locked).
set -eu
cd "$(dirname "$0")/.."
want=$(sed -n 's/^wasm-bindgen = "=\(.*\)"$/\1/p' crates/chat-web/Cargo.toml)
have=$(wasm-bindgen --version | cut -d' ' -f2)
[ "$want" = "$have" ] || { echo "wasm-bindgen $want is needed, here is $have" >&2; exit 1; }
cargo build --release --locked -p chat-web --target wasm32-unknown-unknown
wasm-bindgen --target web --no-typescript --out-dir web/pkg "${CARGO_TARGET_DIR:-target}/wasm32-unknown-unknown/release/chat_web.wasm"
