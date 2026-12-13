FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p hltb-shelf

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home shelf \
    && mkdir -p /var/cache/hltb-shelf \
    && chown shelf:shelf /var/cache/hltb-shelf
COPY --from=build /src/target/release/hltb-shelf /usr/local/bin/hltb-shelf
USER shelf
EXPOSE 3026
ENV HLTB_SHELF_BIND=0.0.0.0:3026 \
    HLTB_SHELF_HTTP=http://127.0.0.1:3026/mcp \
    HLTB_SHELF_HEALTH_URL=http://127.0.0.1:3026/health \
    HLTB_SHELF_ALLOWED_HOSTS=localhost,127.0.0.1,::1,hltb-shelf \
    HLTB_SHELF_CACHE=/var/cache/hltb-shelf
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/hltb-shelf", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/hltb-shelf"]
CMD ["serve"]
