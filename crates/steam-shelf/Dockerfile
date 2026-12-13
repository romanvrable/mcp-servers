FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p steam-shelf

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home shelf \
    && mkdir -p /var/cache/steam-shelf \
    && chown shelf:shelf /var/cache/steam-shelf
COPY --from=build /src/target/release/steam-shelf /usr/local/bin/steam-shelf
USER shelf
EXPOSE 3022
ENV STEAM_SHELF_BIND=0.0.0.0:3022 \
    STEAM_SHELF_CACHE=/var/cache/steam-shelf \
    STEAM_SHELF_HEALTH_URL=http://127.0.0.1:3022/health \
    STEAM_SHELF_ALLOWED_HOSTS=localhost,127.0.0.1,::1,steam-shelf
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/steam-shelf", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/steam-shelf"]
CMD ["serve"]
