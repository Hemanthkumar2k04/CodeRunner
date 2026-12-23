# CodeRunner server

Serves the page, decides who may connect, and runs the programs in Docker. To set it up, see the [main README](../README.md).

```bash
cargo run --release
```

It needs Docker 28 or newer and the images from `runtimes/` (`./setup.sh --images`). It serves the page from `client/dist`, so build that first with `npm run build` in `client/`.

To show or change whether programs have internet, while the server runs and as the same user:

```bash
cargo run --release -- internet on
```

## Settings

These come from the environment only; a `.env` file is not read. The server does not start with a setting it cannot understand.

| Variable | Default | |
|---|---|---|
| `PORT` | `3000` | The `internet` command needs the same value |
| `ALLOWED_NETWORKS` | `10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16` | Who may connect, besides this computer |
| `INTERNET` | `off` | Whether programs have internet when the server starts: `on` or `off` |
| `CLIENT_DIR` | `../client/dist` | The built client |
| `RUN_IDLE_LIMIT_SECONDS` | `300` | End a program or notebook cell when nothing was typed or printed for this long |
| `RUN_TIME_LIMIT_SECONDS` | `1800` | End it after this long in any case. Never more than 30 for `POST /api/run` |
| `RUN_OUTPUT_LIMIT_BYTES` | `1000000` | Printed text of a program or cell. Plots have a limit of their own, 20 MB per cell |
| `MAX_CONCURRENT_SESSIONS` | `50` | Users who can run something at the same time. All programs and cells of one user count once |
| `MAX_QUEUE_SIZE`, `QUEUE_TIMEOUT` | `200`, `60000` | How many more may wait, and for how many milliseconds |
| `RATE_LIMIT_SOCKET_RUN` | `10` | Runs per 10 seconds for each browser connection |
| `RATE_LIMIT_API_RUN` | `30` | `POST /api/run` requests per minute for each IP address |
| `DOCKER_MEMORY`, `DOCKER_MEMORY_PYTHON`, `DOCKER_MEMORY_SQL` | `512m`, `2048m`, `1024m` | Memory per container |
| `DOCKER_CPUS` | `0.5` | CPUs per container |
| `DOCKER_MEMORY_NOTEBOOK`, `DOCKER_CPUS_NOTEBOOK` | `1024m`, `1` | The same for a notebook |
| `SESSION_TTL` | `900000` | Remove a container after this many milliseconds without use |
| `NOTEBOOK_TTL` | `3600000` | Stop the kernel of a notebook, and forget its variables, after this many milliseconds without use |
| `DOCKER_SUBNET_POOL1`, `DOCKER_SUBNET_POOL2` | `10.201`, `10.202` | Address ranges for session networks. Change them if your network uses these |
| `PYTHON_RUNTIME_IMAGE`, `JAVASCRIPT_…`, `JAVA_…`, `CPP_…`, `POSTGRES_…`, `NETWORK_…` | `python-runtime`, … | |

## Good to know

- **A program that waits for input** goes on for as long as someone answers it. When nobody does, it ends after 5 minutes. The same goes for a long calculation that prints nothing.
- **C and C++** compile the files in the folder of the file you run. **Java** compiles that folder and those below it, so `lab1/Main.java` and `lab2/Main.java` do not clash. Classes in a package work.
- **One user can run 5 programs at once, and they share one address, as on a PC.** A client program finds the server program through `localhost`. Two users can use the same port, and cannot reach each other.
- **A user waits in the queue once.** While one of their programs or cells runs, the others start without waiting. Otherwise a class whose server programs take all the slots could not start a client.
- **SQL** runs as the user `postgres`. Tables are kept for 15 minutes without use.
- **Notebooks** run cells with IPython, so `%matplotlib inline`, `!command` and `await` work. Interrupt stops a cell without losing the variables. `input()` gives an error message, as the page has no way to answer it. One user can have 5 notebooks with a kernel; opening another one stops the one that was not used for the longest time.
- **`POST /api/run`** answers 400 for an unknown language or a bad file, 429 when the rate limit is reached, and 503 when the server is busy.

## How it works

| File | Job |
|---|---|
| `main.rs` | Startup, shutdown, routes |
| `access.rs` | Who may connect |
| `client.rs` | Serves the page |
| `internet.rs` | The internet switch: the command, and the note when a program fails without internet |
| `socket.rs`, `notebook.rs`, `api.rs` | The ways to run code: Socket.IO events for programs and notebooks, and `POST /api/run` |
| `session.rs` | One browser connection or HTTP request: its network, containers and runs |
| `language.rs` | The languages and their commands. Start here to add one |
| `runner.rs` | Runs one program |
| `kernel.rs`, `kernel.py` | Runs a notebook: the part on the server, and the part in the container |
| `queue.rs`, `rate.rs` | Who may run now, and how often |
| `docker.rs`, `subnets.rs` | Every call to Docker; addresses for the networks |
| `server.rs`, `config.rs`, `files.rs` | What all connections share; settings; checking uploaded files |

- **A run is over when its program is gone.** After every run the server kills all processes in the container and empties `/app` and `/tmp`, and only then reports the exit code. If that fails, it removes the container. In SQL containers the database itself survives this and recovers in a fraction of a second.
- **Runs at the same time get separate containers**, so that stopping one leaves the others alone. One clean container per language is kept for the next run.
- **The containers of a user share one address.** It belongs to a small extra container in which nothing runs, so no program can end it. SQL containers have addresses of their own, as every database uses the same port. So do the programs of `POST /api/run`, which are always alone.
- **A port is free again when its program is gone.** A new run waits for programs of the same user that were just stopped, and closed connections do not keep the port busy (`tcp_max_tw_buckets`).
- **The internet switch works on addresses, not on programs.** It connects each user's address to the network with a way out, or disconnects it, so it takes effect while programs run. The firewall is loaded when the address container starts. If that fails, the container stops, so there is no moment without it.
- **When in doubt, a program stays offline.** If a user cannot be cut off, their next program does not start. If they cannot be connected, it starts without internet.
- **The address check comes first**, before pages, `/api` and Socket.IO. It uses the address of the connection, never a header.
- **The queue lets people go before scripts**, and otherwise goes by order of arrival.
- **A notebook has one container** with one Python process, which runs its cells in order. Everything it sends goes over one stream, printed text as it is and the rest as marked messages in between, so that nothing arrives out of order. The server treats these messages as untrusted, since a cell can write them, too.
- **HTML from notebooks is not passed on.** It would run in the page of whoever opens the notebook, so tables appear as text.
- **Slow browsers slow the program down.** Output waits for the connection instead of piling up in memory or getting lost.
- **Message order matters.** Socket.IO handlers run in order only up to their first `async` block, so `socket.rs` registers runs and handles input and Stop before it.

Containers and networks carry the label `coderunner.server=rust-<port>`. When it starts, the server deletes what is left with its own label.

## Tests

```bash
cargo test
```

```bash
cargo build && node --test "tests/*.test.mjs"
```

See the [testing guide](../docs/testing.md).
