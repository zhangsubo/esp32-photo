FROM rust:1-bookworm AS builder

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY static ./static

RUN cargo build --release

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates fonts-noto-cjk \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /app --shell /usr/sbin/nologin espphoto \
    && mkdir -p /data \
    && chown espphoto:espphoto /data

WORKDIR /app
COPY --from=builder /src/target/release/esp32-photo-server /usr/local/bin/esp32-photo-server

USER espphoto
VOLUME ["/data"]
EXPOSE 8765

ENTRYPOINT ["/usr/local/bin/esp32-photo-server"]
CMD ["serve", "--host", "0.0.0.0", "--port", "8765", "--data-dir", "/data"]
