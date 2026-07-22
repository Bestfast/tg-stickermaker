#!/usr/bin/env bash
# Run cargo (or any command) inside the dev container, so that no Rust
# toolchain is needed on the host.
#
#   ./dev.sh build --release
#   ./dev.sh clippy --all-targets -- -D warnings
#   ./dev.sh test
#   ./dev.sh fmt
#   ./dev.sh --shell            # interactive shell in the dev container
#
# Build artefacts and the cargo registry live in named Docker volumes, so
# repeated builds are incremental and the source tree stays clean.
set -euo pipefail

IMAGE=stickerbot-dev
CARGO_VOL=stickerbot-cargo
TARGET_VOL=stickerbot-target
# A user-defined bridge network. On hosts whose FORWARD policy is DROP (this
# one), the default `bridge` network has no egress, but Docker installs the
# needed ACCEPT rules for user-defined networks.
NET=stickerbot-net
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
UIDGID="$(id -u):$(id -g)"

BUILDER=stickerbot-builder

if ! docker network inspect "$NET" >/dev/null 2>&1; then
    docker network create "$NET" >/dev/null
fi

# BuildKit cannot use a custom network with the default builder, so builds go
# through a docker-container builder attached to $NET.
if ! docker buildx inspect "$BUILDER" >/dev/null 2>&1; then
    docker buildx create --name "$BUILDER" --driver docker-container \
        --driver-opt network="$NET" --bootstrap >/dev/null
fi

# Build the toolchain image if missing.
if ! docker image inspect "$IMAGE" >/dev/null 2>&1; then
    docker buildx build --builder "$BUILDER" --load \
        -f "$ROOT/Dockerfile.dev" -t "$IMAGE" "$ROOT"
fi

# Create the cache volumes and make them writable by the host user.
for vol in "$CARGO_VOL" "$TARGET_VOL"; do
    if ! docker volume inspect "$vol" >/dev/null 2>&1; then
        docker volume create "$vol" >/dev/null
        docker run --rm -v "$vol:/vol" "$IMAGE" chown "$UIDGID" /vol
    fi
done

run() {
    docker run --rm -t \
        --network "$NET" \
        --user "$UIDGID" \
        -v "$ROOT:/work" \
        -v "$CARGO_VOL:/cargo" \
        -v "$TARGET_VOL:/target" \
        -e CARGO_HOME=/cargo \
        -e CARGO_TARGET_DIR=/target \
        "$@"
}

if [[ "${1:-}" == "--shell" ]]; then
    shift
    exec docker run --rm -it \
        --network "$NET" \
        --user "$UIDGID" \
        -v "$ROOT:/work" \
        -v "$CARGO_VOL:/cargo" \
        -v "$TARGET_VOL:/target" \
        -e CARGO_HOME=/cargo \
        -e CARGO_TARGET_DIR=/target \
        "$IMAGE" bash
fi

if [[ "${1:-}" == "--raw" ]]; then
    shift
    run "$IMAGE" "$@"
else
    run "$IMAGE" cargo "$@"
fi
