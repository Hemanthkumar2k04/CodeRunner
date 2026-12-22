# CodeRunner server in Rust

The replacement for the Node server in [`server/`](../server), in progress. The React client works with either one, unchanged.

| | |
|---|---|
| Works | Running Python, JavaScript, Java, C, C++ and SQL from the editor, with live output, typed input and Stop; `POST /api/run`; the queue; rate, time and output limits; a separate network for each session; cleanup |
| Not yet | Notebooks, the admin page, Docker Compose |

Until those are done, the Node server is the one to deploy.

## Running it

You need Rust, Docker, and the images from `runtimes/` (see [Local Development](../README.md#local-development)). Stop the Node server first, as both use port 3000. From this directory:

```bash
cargo run --release
```

Then start the client as usual with `npm run dev` in `client/`.

## Settings

These come from the environment only; a `.env` file is not read. Names and units are those of the Node server, except for the three `RUN_` settings, which are new.

| Variable | Default | |
|---|---|---|
| `PORT` | `3000` | |
| `RUN_IDLE_LIMIT_SECONDS` | `300` | End a program when nothing was typed or printed for this long |
| `RUN_TIME_LIMIT_SECONDS` | `1800` | End a program after this long in any case. Never more than 30 for `POST /api/run` |
| `RUN_OUTPUT_LIMIT_BYTES` | `1000000` | |
| `MAX_CONCURRENT_SESSIONS` | `50` | Programs that run at the same time |
| `MAX_QUEUE_SIZE`, `QUEUE_TIMEOUT` | `200`, `60000` | How many more may wait, and for how many milliseconds |
| `RATE_LIMIT_SOCKET_RUN` | `10` | Runs per 10 seconds for each browser connection |
| `RATE_LIMIT_API_RUN` | `30` | `POST /api/run` requests per minute for each IP address |
| `DOCKER_MEMORY`, `DOCKER_MEMORY_PYTHON`, `DOCKER_MEMORY_SQL` | `512m`, `2048m`, `1024m` | Memory per container |
| `DOCKER_CPUS` | `0.5` | CPUs per container |
| `SESSION_TTL` | `900000` | Remove a container after this many milliseconds without use |
| `DOCKER_SUBNET_POOL1`, `DOCKER_SUBNET_POOL2` | `10.201`, `10.202` | Address ranges for session networks. Change them if your LAN uses these |
| `PYTHON_RUNTIME_IMAGE`, `JAVASCRIPT_…`, `JAVA_…`, `CPP_…`, `POSTGRES_…` | `python-runtime`, … | |

## Differences from the Node server

- **Stop really ends the program**, and so do the limits. A program that waits for input goes on for as long as someone answers it. When nobody does, it ends after 5 minutes. The same goes for a long calculation that prints nothing.
- **JavaScript** programs that read input with `readline` exit when they are done. On the Node server they keep running until someone presses Stop.
- **C and C++** compile the files in the folder of the file you run, not always the top folder. Data files such as `.txt` and `.csv` are available to the program.
- **Java** compiles the folder of the file you run and those below it, so `lab1/Main.java` and `lab2/Main.java` do not clash. Classes in a package work.
- **SQL** runs as the `postgres` user instead of root. Tables are kept for 15 minutes without use instead of 90 seconds.
- **One user can run 5 programs at once**, so nobody can fill the queue alone.
- **`POST /api/run`** answers 400 instead of 200 for an unknown language, and 503 when the server is busy. The header `X-Load-Test` no longer skips the rate limit: raise `RATE_LIMIT_API_RUN` for a load test.
- **CORS** allows pages from the same host on any port. `CORS_ORIGINS` is not used.

## How it works

| File | Job |
|---|---|
| `main.rs` | Startup, shutdown, routes |
| `socket.rs`, `api.rs` | The two ways to run code: Socket.IO events and `POST /api/run` |
| `session.rs` | One browser connection or HTTP request: its network, containers and runs |
| `language.rs` | The languages and their commands. Start here to add one |
| `runner.rs` | Runs one program. The only place that does |
| `queue.rs`, `rate.rs` | Who may run now, and how often |
| `docker.rs`, `subnets.rs` | Every call to Docker; addresses for the networks |
| `server.rs`, `config.rs`, `files.rs` | What all connections share; settings; checking uploaded files |

- **A run is over when its program is gone.** After every run the server kills all processes in the container and empties `/app` and `/tmp`, and only then reports the exit code. If that fails, it removes the container. In SQL containers the database itself survives this and recovers in a fraction of a second.
- **Runs at the same time get separate containers** on the session's network, so a server and a client program can talk to each other, and stopping one leaves the other alone. One clean container per language is kept for the next run.
- **The queue lets people go before scripts**, and otherwise goes by order of arrival.
- **Slow browsers slow the program down.** Output waits for the connection instead of piling up in memory or getting lost.
- **Message order matters.** Socket.IO handlers run in order only up to their first `async` block, so `socket.rs` registers runs and handles input and Stop before it.

Containers and networks carry the label `coderunner.server=rust-<port>`. When it starts, the server deletes what is left with its own label.

## Tests

```bash
cargo test
```

The live tests run real programs in Docker, on servers of their own on ports 3055 to 3057, using the Socket.IO library from `client/node_modules`. They need all five images and take about 30 seconds:

```bash
cargo build && node --test "tests/*.test.mjs"
```
