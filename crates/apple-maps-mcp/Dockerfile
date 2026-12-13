FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p apple-maps-mcp

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home mcp
COPY --from=build /src/target/release/apple-maps-mcp /usr/local/bin/apple-maps-mcp
USER mcp
EXPOSE 3027
ENV APPLE_MAPS_BIND=0.0.0.0:3027 \
    APPLE_MAPS_HEALTH_URL=http://127.0.0.1:3027/health \
    APPLE_MAPS_ALLOWED_HOSTS=localhost,127.0.0.1,::1,apple-maps-mcp
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD ["/usr/local/bin/apple-maps-mcp", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/apple-maps-mcp"]
CMD ["serve"]
