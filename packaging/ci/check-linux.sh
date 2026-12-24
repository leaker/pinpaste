#!/usr/bin/env bash
# Run Clippy and the tests on Ubuntu 24.04 with fonts of its desktop. Needs Docker. The image
# pinpaste-check:local and the volume pinpaste-check keep the next run short. Remove them to free
# the space.
set -euo pipefail
cd "$(dirname "$0")/../.."

docker build --quiet --tag pinpaste-check:local --file - packaging/ci >/dev/null <<'DOCKER'
FROM ubuntu:24.04
COPY install-linux-deps.sh /tmp/
RUN bash /tmp/install-linux-deps.sh && apt-get install -y --no-install-recommends \
    fonts-liberation fonts-noto-cjk fonts-noto-color-emoji fonts-noto-core fonts-ubuntu rustup
ENV CARGO_HOME=/cache/cargo RUSTUP_HOME=/cache/rustup CARGO_TARGET_DIR=/cache/target \
    CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
DOCKER

docker run --rm --volume "$PWD:/repo:ro" --volume pinpaste-check:/cache --workdir /repo \
  pinpaste-check:local bash -euc '
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked
  '
