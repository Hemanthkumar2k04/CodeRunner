# The server and the client, for docker-compose.yml.

FROM node:24-alpine AS client
WORKDIR /client
COPY client/package*.json ./
# Copies the icons after the installation
COPY client/scripts/ scripts/
RUN npm ci
COPY client/ ./
RUN npm run build

FROM rust:1-alpine AS server
RUN apk add --no-cache musl-dev
WORKDIR /server
COPY server-rust/Cargo.toml server-rust/Cargo.lock ./
COPY server-rust/src/ src/
RUN cargo build --release --locked

FROM alpine:3.22
COPY --from=server /server/target/release/coderunner-server /usr/local/bin/
COPY --from=client /client/dist /srv/client
ENV CLIENT_DIR=/srv/client
EXPOSE 3000
CMD ["coderunner-server"]
