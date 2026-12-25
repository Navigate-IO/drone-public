#!/usr/bin/env bash
# Builds the Pi binaries and puts them in deployment/, named after `uname -m`.
set -euo pipefail
cd "$(dirname "$0")"

armv7=armv7-unknown-linux-musleabihf
arm64=aarch64-unknown-linux-musl

rustup target add "$armv7" "$arm64"
cargo test --locked
# Keep this machine's home directory out of the published binaries.
hide="rustflags=['--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}/registry/src=crates','--remap-path-prefix=$PWD=drone-server']"
cargo build --locked --release --target "$armv7" --target "$arm64" \
    --config "target.$armv7.$hide" --config "target.$arm64.$hide"
install -m 755 "target/$armv7/release/drone-server" ../deployment/drone-server-armv7l
install -m 755 "target/$arm64/release/drone-server" ../deployment/drone-server-aarch64
ls -l ../deployment/drone-server-*
