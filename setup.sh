#!/bin/bash
# Prepares CodeRunner on Linux or macOS. See --help.

set -e
cd "$(dirname "${BASH_SOURCE[0]}")"

usage() {
    cat <<'END'
Usage: ./setup.sh [option]

  (none)      Build everything, to run the server directly on this machine
  --images    Build only the Docker images that programs run in
  --docker    Build and start everything with Docker Compose, to try it out
  --help      Show this
END
}

step() { printf '\n\033[1m%s\033[0m\n' "$1"; }
fail() { printf '\033[31m%s\033[0m\n' "$1" >&2; exit 1; }
need() { command -v "$1" > /dev/null || fail "$1 is missing. Install it from $2"; }

check_docker() {
    need docker https://docs.docker.com/get-docker/
    local version
    version=$(docker version --format '{{.Server.Version}}' 2> /dev/null) ||
        fail "Cannot reach Docker. Is it running, and is your user in the group \"docker\"?"
    # The first version that can cut off programs from every network
    [ "${version%%.*}" -ge 28 ] || fail "Docker $version is too old, version 28 or newer is needed."
}

build_images() {
    step "Building the images for programs. The first time takes a few minutes."
    local folder pids=()
    for folder in runtimes/*/; do
        folder=$(basename "$folder")
        (docker build -q -t "$folder-runtime" "runtimes/$folder" > /dev/null && echo "  $folder-runtime") &
        pids+=($!)
    done
    local pid
    for pid in "${pids[@]}"; do
        wait "$pid" || fail "An image could not be built, see above."
    done
}

case "${1:-}" in
    --help | -h) usage; exit ;;
    --images) check_docker; build_images; exit ;;
    --docker)
        check_docker
        docker compose version > /dev/null 2>&1 || fail "Docker Compose V2 is missing."
        step "Building and starting everything. The first time takes several minutes."
        docker compose up --build --wait -d
        step "CodeRunner is ready at http://localhost:3101"
        echo "Stop it with: docker compose down"
        exit
        ;;
    "") ;;
    *) usage >&2; exit 2 ;;
esac

check_docker
need npm "https://nodejs.org/ (20.19 or newer)"
need cargo https://rustup.rs/
build_images
step "Building the client"
(cd client && npm ci && npm run build)
step "Building the server"
(cd server-rust && cargo build --release)

step "Done. Start the server with:"
echo "cd server-rust && ./target/release/coderunner-server"
echo
echo "Then open http://localhost:3000"
