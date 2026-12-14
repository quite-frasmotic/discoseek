FROM rust:1-slim-trixie AS build

RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake g++ make perl pkg-config \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src src
RUN touch src/main.rs && cargo build --release --locked

FROM debian:trixie-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates ffmpeg \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
# The bot saves to data/ in its working folder; the volume is mounted at /data
RUN mkdir /data && ln -s /data /app/data
COPY --from=build /app/target/release/discoseek /usr/local/bin/discoseek
COPY resources resources

STOPSIGNAL SIGTERM

CMD ["discoseek"]
