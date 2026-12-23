# Testing

All tests, one after the other:

```bash
./scripts/run-tests.sh
```

There is no CI, so run this before you open a pull request.

| What | Where | Command | Needs |
|---|---|---|---|
| Parts of the server | next to the code, `server-rust/src/` | `cargo test` | |
| Everything together | `server-rust/tests/*.test.mjs` | `cargo build && node --test "tests/*.test.mjs"` | Docker, all images, a built client |
| Parts of the client | next to the code, `client/src/` | `npm run test:run` | |
| Types of the client | | `npm run build` | |

Run them in `server-rust/` or `client/`.

## Everything together

These tests start real servers and run real programs in Docker, through the Socket.IO library of the client. They take a little over a minute.

| File | Covers | Ports |
|---|---|---|
| `run` | Output, input, Stop, exit codes, several programs at once | 3055 |
| `limits` | Queue, rates, limits on time and output | 3057 |
| `languages` | Every language, and the sample programs in `tests/programs/` | 3056 |
| `notebooks` | Cells, plots, interrupting, limits | 3058–3060 |
| `network` | Users are kept apart, one user's programs find each other | 3061 |
| `access` | Refused addresses, requests from other websites, serving the page | 3062, 3063, 3069 |
| `internet` | The switch, and what stays out of reach when it is on. Needs an internet connection | 3064 |
| `browser` | The page in Chrome, with every address but the server blocked. Skipped without Chrome | 3065 |

One file, or one test:

```bash
node --test tests/run.test.mjs
```

```bash
node --test --test-name-pattern="Ctrl" tests/browser.test.mjs
```

To test a different build of the server, set `PROFILE` to its folder in `target/`, such as `PROFILE=release`.

## Parts of the client

> [!WARNING]
> These tests do not test the client. Each one checks a copy of the code written inside the test, so they pass even when the client is broken. New tests should import what they test.

Until they are rewritten, `browser.test.mjs` is the one that checks the real page.

`npm run lint` reports some older problems. Do not add new ones.

## Troubleshooting

| Problem | Likely cause |
|---|---|
| "cannot reach Docker" | Docker is not running, or your user is not in the group `docker` |
| "the image … has not been built" | Run `./setup.sh --images` |
| The page says "The client has not been built" | Run `npm run build` in `client/` |
| The page says "CodeRunner can only be used from the college network" | The address of the PC is missing in `ALLOWED_NETWORKS`. The log names it |
| A container or network is left behind | Stop the server, then run `./scripts/cleanup.sh` |
