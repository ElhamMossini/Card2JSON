# ---------- Stage 1: build (builder) ----------
# Official image with the Rust compiler. Used only to compile the program.
FROM rust:1-slim-bookworm AS builder
WORKDIR /app

# First copy only the dependency list and compile the libraries.
# When the code changes this layer is reused, so builds are much faster.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

# Now copy the real code and compile the program.
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

# ---------- Stage 2: run (runtime) ----------
# Small Debian image without the Rust compiler. Only the finished program goes here.
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 10001 app
WORKDIR /app

# Take the program compiled in stage 1.
COPY --from=builder /app/target/release/kartvizit-api /usr/local/bin/kartvizit-api

# Folder for stored results (mounted from outside at run time).
RUN mkdir -p /app/data && chown app:app /app/data
USER app

# Listen on every network interface inside the container; otherwise it cannot be reached from outside.
ENV API_BIND_ADDR=0.0.0.0:8090
EXPOSE 8090

CMD ["kartvizit-api"]
