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
# What the page has in it and under which licenses, for its settings.
{
  echo 'Backseat, https://github.com/ArtemNA/backseat'
  echo 'Copyright (C) ArtemNA and contributors. Its license is the first below; those of the libraries in it follow.'
  echo
  cat LICENSE
} > web/pkg/licenses.txt
rest=$(mktemp)
trap 'rm -f "$rest"' EXIT
cargo run --quiet --locked -p licenses -- chat-web wasm32-unknown-unknown "$rest"
{ echo; cat "$rest"; } >> web/pkg/licenses.txt
