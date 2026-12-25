FROM rust:1.100-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p freshrss-mcp

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home freshrss-mcp
COPY --from=build /src/target/release/freshrss-mcp /usr/local/bin/freshrss-mcp
USER freshrss-mcp
EXPOSE 3027
ENV FRESHRSS_MCP_BIND=0.0.0.0:3027 \
    FRESHRSS_MCP_ALLOWED_HOSTS=localhost,127.0.0.1,::1,freshrss-mcp
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/freshrss-mcp", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/freshrss-mcp"]
CMD ["serve"]
