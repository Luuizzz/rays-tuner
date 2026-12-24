#!/usr/bin/env bash
# Compila rays-tuner.exe en Ubuntu 24.04 con el paquete mingw-w64, igual que GitHub Actions.
set -euo pipefail
cd "$(dirname "$0")"

# Sin rutas de la máquina dentro del .exe, para que dos equipos obtengan el mismo archivo.
export RUSTFLAGS="--remap-path-prefix=$PWD=/rays-tuner --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo -Clink-arg=-Wl,--no-insert-timestamp"
cargo build --release --locked --target x86_64-pc-windows-gnu --target-dir target/win

mkdir -p target/salida
cp target/win/x86_64-pc-windows-gnu/release/rays-tuner.exe target/salida/
cd target/salida
sha256sum rays-tuner.exe | tee SHA256SUMS
