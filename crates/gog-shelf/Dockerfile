FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p gog-shelf

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home shelf \
    && mkdir -p /var/cache/gog-shelf \
    && chown shelf:shelf /var/cache/gog-shelf
COPY --from=build /src/target/release/gog-shelf /usr/local/bin/gog-shelf
USER shelf
EXPOSE 3024
ENV GOG_SHELF_BIND=0.0.0.0:3024 \
    GOG_SHELF_CACHE=/var/cache/gog-shelf \
    GOG_SHELF_HEALTH_URL=http://127.0.0.1:3024/health \
    GOG_SHELF_ALLOWED_HOSTS=localhost,127.0.0.1,::1,gog-shelf \
    GOG_COUNTRY=AT \
    GOG_CURRENCY=EUR \
    GOG_LOCALE=en-US
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/gog-shelf", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/gog-shelf"]
CMD ["serve"]
