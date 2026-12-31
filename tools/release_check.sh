#!/bin/sh
# The automated half of docs/RELEASE.md. Stops at the first failure.
set -e
cd "$(dirname "$0")/.."
step() { printf '\n== %s\n' "$1"; }

step "1. build (no warnings)"
out=$(cargo build --release 2>&1); echo "$out" | tail -1
if echo "$out" | grep -q '^warning'; then echo "$out" | grep -A5 '^warning'; exit 1; fi

step "2. tests"
cargo test --release 2>&1 | grep -E '^test result|FAILED|panicked'
cargo test --release >/dev/null 2>&1

step "3. conformance (6 tiers)"
python3 tools/conform.py | tail -1

step "4. fuzzing"
./target/release/trine fuzz --cases 300 | tail -1
./target/release/trine fuzz --native --cases 100 | tail -1

step "5. benchmarks"
python3 tools/bench.py | tail -3

step "6. examples formatted and lint-clean"
for f in examples/*.tr; do
  ./target/release/trine fmt "$f" --check
  ./target/release/trine lint "$f" --strict
done
echo "ok"

step "7. docs site and gallery"
python3 tools/site.py "${TMPDIR:-/tmp}/trine-site"
python3 tools/gallery.py --check

step "8. the compiler as WebAssembly (the playground; needs rustup target wasm32-wasip1 and pip's wasmtime)"
RUSTFLAGS="-C link-arg=-zstack-size=268435456" cargo build --release --target wasm32-wasip1 2>&1 | tail -1
out=$(python3 tools/playground_check.py target/wasm32-wasip1/release/trine.wasm 2>&1) || { echo "$out"; exit 1; }
echo "$out" | tail -1
node playground/test_node.mjs target/wasm32-wasip1/release/trine.wasm

printf '\nautomated checks passed; now the by-hand items in docs/RELEASE.md\n'
