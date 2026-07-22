# Built natively per architecture (no cross-compilation): every dependency is
# either pure Rust or bundles its own C source, so linux/arm64 needs no extra
# toolchain.
FROM rust:1-slim-bookworm AS build

WORKDIR /src

# Compile the dependency graph on its own layer so that source-only edits do not
# trigger a full rebuild.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release \
    && rm -rf src

COPY src ./src
# cargo skips rebuilding when only mtime changed, so force main.rs to look new.
RUN touch src/main.rs && cargo build --release


FROM debian:bookworm-slim AS runtime

# Links the GHCR package to the repository, so it inherits the repo's
# visibility and permissions instead of needing to be wired up by hand.
LABEL org.opencontainers.image.source="https://github.com/Bestfast/tg-stickermaker"
LABEL org.opencontainers.image.description="Telegram bot that adds replied-to media to a group's sticker pack"

# ffmpeg/ffprobe do the video sticker conversion; ca-certificates is needed for
# HTTPS to the Telegram API.
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ffmpeg \
        ca-certificates \
    && rm -rf /var/lib/apt/lists/*

RUN useradd --system --create-home --uid 10001 stickerbot

COPY --from=build /src/target/release/stickerbot /usr/local/bin/stickerbot

# The SQLite database lives here; mount a volume to keep it across restarts.
RUN mkdir -p /data && chown stickerbot:stickerbot /data
VOLUME /data

USER stickerbot
WORKDIR /data

ENV STICKERBOT_DB_PATH=/data/stickerbot.db
ENTRYPOINT ["/usr/local/bin/stickerbot"]
