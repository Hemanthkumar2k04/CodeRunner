# CodeRunner server in Rust

The replacement for the Node server in [`server/`](../server), in progress. The React client works with either one, unchanged.

| | |
|---|---|
| Works | Python runs with live output, typed input, Stop, a time limit and an output limit; a separate network for each session; cleanup when users leave and when the server stops |
| Not yet | Other languages, the queue and rate limits, `POST /api/run`, notebooks, the admin page, Docker Compose |

Until those are done, the Node server is the one to deploy.

## Running it

You need Rust, Docker, and the `python-runtime` image (see [Local Development](../README.md#local-development)). Stop the Node server first, as both use port 3000. From this directory:

```bash
cargo run --release
```

Then start the client as usual with `npm run dev` in `client/`.

| Variable | Default | |
|---|---|---|
| `PORT` | `3000` | |
| `PYTHON_RUNTIME_IMAGE` | `python-runtime` | |
| `DOCKER_MEMORY_PYTHON` | `2048m` | Memory per container |
| `DOCKER_CPUS` | `0.5` | CPUs per container |
| `RUN_TIME_LIMIT_SECONDS` | `300` | Includes time spent waiting for input |
| `RUN_OUTPUT_LIMIT_BYTES` | `1000000` | |

These come from the environment only; a `.env` file is not read.

## How it works

| File | Job |
|---|---|
| `main.rs` | Startup, shutdown, HTTP |
| `socket.rs` | The Socket.IO events that the client uses |
| `session.rs` | One browser connection: its network, containers and runs |
| `runner.rs` | Runs one program. The only place that does |
| `docker.rs` | Every call to Docker |
| `files.rs`, `config.rs` | Checking uploaded files; settings |

- **A run is over when its program is gone.** After every run the server kills all processes in the container and empties `/app` and `/tmp`, and only then reports the exit code. If that fails, it removes the container.
- **Runs at the same time get separate containers** on the session's network, so a server and a client program can talk to each other, and stopping one leaves the other alone. One clean container is kept for the next run.
- **Slow browsers slow the program down.** Output waits for the connection instead of piling up in memory or getting lost.
- **Message order matters.** Socket.IO handlers run in order only up to their first `async` block, so `socket.rs` handles input and Stop before it.

Containers and networks carry the label `coderunner.server=rust`. The server deletes everything with that label when it starts, so run only one per machine.

## Tests

```bash
cargo test
```

The live tests start the server on port 3055 and run real programs in Docker, using the Socket.IO library from `client/node_modules`. They take about 30 seconds, and end any other copy of this server's containers:

```bash
cargo build && node --test tests/live.mjs
```
