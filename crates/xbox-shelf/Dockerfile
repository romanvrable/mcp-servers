FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p xbox-shelf

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home shelf \
    && mkdir -p /var/cache/xbox-shelf \
    && chown shelf:shelf /var/cache/xbox-shelf
COPY --from=build /src/target/release/xbox-shelf /usr/local/bin/xbox-shelf
COPY crates/xbox-shelf/data/xbox-d2d.example.json /opt/xbox-shelf/xbox-d2d.example.json
USER shelf
EXPOSE 3023
ENV XBOX_SHELF_BIND=0.0.0.0:3023 \
    XBOX_SHELF_CACHE=/var/cache/xbox-shelf \
    XBOX_SHELF_HEALTH_URL=http://127.0.0.1:3023/health \
    XBOX_SHELF_ALLOWED_HOSTS=localhost,127.0.0.1,::1,xbox-shelf \
    XBOX_D2D_DATASET=/opt/xbox-shelf/xbox-d2d.example.json \
    XBOX_MARKET=US \
    XBOX_LANGUAGES=en-US
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/xbox-shelf", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/xbox-shelf"]
CMD ["serve"]
