FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p epic-shelf

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home shelf \
    && mkdir -p /var/cache/epic-shelf \
    && chown shelf:shelf /var/cache/epic-shelf
COPY --from=build /src/target/release/epic-shelf /usr/local/bin/epic-shelf
USER shelf
EXPOSE 3025
ENV EPIC_SHELF_BIND=0.0.0.0:3025 \
    EPIC_SHELF_CACHE=/var/cache/epic-shelf \
    EPIC_SHELF_HEALTH_URL=http://127.0.0.1:3025/health \
    EPIC_SHELF_ALLOWED_HOSTS=localhost,127.0.0.1,::1,epic-shelf \
    EPIC_COUNTRY=AT \
    EPIC_LOCALE=en-US
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/epic-shelf", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/epic-shelf"]
CMD ["serve"]
