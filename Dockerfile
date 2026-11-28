FROM node:24-bookworm-slim AS frontend
WORKDIR /app/frontend
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

FROM rust:1-bookworm AS backend
WORKDIR /app
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY backend/ ./backend/
COPY --from=frontend /app/frontend/dist ./frontend/dist
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libstdc++6 acl && rm -rf /var/lib/apt/lists/* && useradd --create-home --uid 10001 indexer && install -d -o indexer -g indexer /home/indexer/data /documents
COPY --from=backend /app/target/release/document-indexer /usr/local/bin/document-indexer
USER indexer
WORKDIR /home/indexer
EXPOSE 9140
VOLUME ["/home/indexer/data", "/documents"]
ENTRYPOINT ["document-indexer", "serve", "--listen", "0.0.0.0:9140", "--data-dir", "/home/indexer/data"]
