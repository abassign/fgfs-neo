# syntax=docker/dockerfile:1
# ---------------------------------------------------------------------------
# fgfs-neo — container image (renderer + launcher).
#
#   docker compose build
#   docker compose up -d          ->  http://localhost:8040/
#
# Two stages: the Rust workspace is compiled in `build`, the runtime image
# carries only the two binaries (`fgviewer`, `fg-launcher`), the scripts and
# Mesa's software Vulkan driver (lavapipe) so rendering works without a GPU.
# ---------------------------------------------------------------------------

FROM rust:1.99.1-bookworm AS build

WORKDIR /src

# winit loads X11/Wayland with dlopen at run time, wgpu loads libvulkan with
# dlopen too: no GUI/vulkan headers are needed to link, only pkg-config.
RUN apt-get update \
 && apt-get install -y --no-install-recommends pkg-config \
 && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY shaders ./shaders
COPY assets ./assets

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --bin fgviewer --bin fg-launcher \
 && mkdir -p /out \
 && cp target/release/fgviewer target/release/fg-launcher /out/

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git socat file python3 \
      libvulkan1 mesa-vulkan-drivers vulkan-tools \
      libx11-6 libxext6 libxkbcommon0 libwayland-client0 \
 && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# The launcher resolves the repository from the binary path
# (`<repo>/target/release/fg-launcher`): Cargo.toml + an empty crates/ are
# enough. Its mtime is forced older than the binaries so the launcher does not
# think the sources are newer and try to run `cargo build` at "Avvia".
COPY --from=build /src/Cargo.toml ./Cargo.toml
RUN mkdir -p crates assets/cache /data/home /data/fgdata /data/scenery /data/aircraft /data/models \
 && touch -d '2000-01-01 00:00:00' Cargo.toml

COPY --from=build /out/fgviewer ./target/release/fgviewer
COPY --from=build /out/fg-launcher ./target/release/fg-launcher

COPY scripts/docker-entrypoint.sh scripts/bootstrap-data.sh scripts/fetch-terrascenery.sh ./scripts/
RUN chmod +x ./scripts/docker-entrypoint.sh ./scripts/bootstrap-data.sh ./scripts/fetch-terrascenery.sh

ENV FG_ROOT=/data/fgdata \
    FG_TREE=/app \
    FG_SCENERY=/data/scenery \
    FG_AIRCRAFT_ROOT=/data/aircraft \
    HOME=/data/home \
    XDG_CONFIG_HOME=/data/home/.config \
    XDG_CACHE_HOME=/data/home/.cache \
    RUST_LOG=info

VOLUME ["/data"]
EXPOSE 8040

ENTRYPOINT ["/app/scripts/docker-entrypoint.sh"]
CMD ["launcher"]
