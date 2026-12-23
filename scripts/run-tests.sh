#!/bin/bash
# Runs all tests. The last part needs Docker and the images, see setup.sh.

cd "$(dirname "${BASH_SOURCE[0]}")/.." || exit 1
failed=()

run() {
    echo "── $1"
    (cd "$2" && eval "$3") || failed+=("$1")
}

run "Client: types and build" client "npm run build > /dev/null"
run "Client: unit tests" client "npm run test:run"
run "Server: format and lint" server-rust "cargo fmt --check && cargo clippy --all-targets -- -D warnings"
run "Server: unit tests" server-rust "cargo test"
run "Everything together" server-rust "cargo build && node --test 'tests/*.test.mjs'"

echo
if [ ${#failed[@]} -gt 0 ]; then
    printf 'Failed: %s\n' "${failed[@]}"
    exit 1
fi
echo "All tests passed."
