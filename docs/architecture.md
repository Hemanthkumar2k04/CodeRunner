# System Architecture

How CodeRunner is put together and what happens when someone presses Run.

## Overview

CodeRunner has three parts:

- a **React client** with a Monaco editor, a file tree and a console
- a **Node.js server** that queues executions and drives Docker
- short-lived **runtime containers**, one image per language, where user code runs

```
Browser ──── Socket.IO + HTTP ────► Server ──── Docker Engine API ────► Runtime containers
                                      │                                  one network per user session
                                      ├─ ExecutionQueue    who runs next
                                      ├─ SessionPool       container reuse and expiry
                                      ├─ NetworkManager    networks and subnets
                                      └─ KernelManager     notebook processes
```

| Setup | Client | Server | How the browser reaches the server |
|---|---|---|---|
| Local development | Vite on `:5173` | `:3000` | Vite proxies `/api` and `/admin/*`; the socket connects to `:3000` directly |
| Docker Compose | nginx on `:3101` | `:3100`, internal only | nginx proxies `/api/` and `/socket.io/`, and answers `/admin` with 403 |

All server state (queue, pool, metrics, logs) is in memory and is lost on restart. Run only one server per Docker host: each server removes session containers it does not recognise, so two would delete each other's.

## Life of an execution

1. The client emits `run` with the active file marked `toBeExec`, the other files of the same language, and data files such as `.csv` and `.json`.
2. The server applies the per-socket rate limit and puts the request in the queue.
3. When a slot is free, the server validates the files.
4. It gets a container from the pool, creating the session's network and the container if needed.
5. The files are streamed into `/app` as an in-memory tar archive. Nothing is written to the host's disk.
6. The language's command is executed in the container. Output is batched every 100 ms and sent as `output` events. Text from `input` events goes to stdin.
7. When the process ends the server sends `exit` with the exit code and duration, and returns the container to the pool.

`POST /api/run` follows the same steps in a separate function (`executeWithSessionContainer`), waits for the program to finish, and returns everything in one response.

### Commands

| Language | Image | Command |
|---|---|---|
| `python` | `python-runtime` (3.12 with numpy, pandas, matplotlib, scipy, scikit-learn, seaborn, pillow) | `python -u <file>` |
| `javascript` | `javascript-runtime` (Node 18) | `node <file>` |
| `cpp` | `cpp-runtime` (Alpine GCC) | compiles every `.c` file with `gcc`, or every C++ file with `g++`, in the top-level folder, then runs the result |
| `java` | `java-runtime` (JDK 17) | compiles every `.java` file, then runs the class named after the active file |
| `sql` | `postgres-runtime` (PostgreSQL 15) | `psql -f <file>` against a server inside the container |

## Server

Located in `server/src/`.

| File | Responsibility |
|---|---|
| `index.ts` | HTTP routes, socket events, `ExecutionQueue`, file validation, commands, startup checks, cleanup timers, shutdown |
| `pool.ts` | Containers per session: creation, reuse, expiry |
| `networkManager.ts` | Session networks, subnet allocation, orphan cleanup |
| `kernelManager.ts` | Notebook kernels |
| `dockerClient.ts` | The only module that talks to the Docker Engine API |
| `adminRoutes.ts` | `/admin/*` endpoints and their authentication |
| `adminMetrics.ts`, `pipelineMetrics.ts` | Usage metrics and execution timings |
| `testRunner.ts` | Starts load tests for the admin dashboard |
| `config.ts` | Settings from environment variables |
| `logger.ts` | In-memory log buffer |

### Execution queue

| Setting | Default | Variable |
|---|---|---|
| Executions at once | 50 | `MAX_CONCURRENT_SESSIONS` |
| Waiting requests | 200 | `MAX_QUEUE_SIZE` |
| Longest wait | 60 s | `QUEUE_TIMEOUT` |

Browser runs have priority 2 and `/api/run` has priority 1; equal priorities run in order of arrival. Notebook cells do not use the queue. When the queue is full, `/api/run` answers 503.

### Container pool

The pool is keyed by session. For browser users the session is the Socket.IO connection (`socket.id`), not the `sessionId` in event payloads, which only identifies one run.

- A container is reused by later runs of the same language in the same session. If it is still busy or being cleaned, another one is created.
- It is removed after 90 seconds without use (`SESSION_TTL`), or when the user disconnects. The expiry check runs every 30 seconds.
- `/app` and `/tmp` are emptied after Python and SQL runs. For JavaScript, C/C++ and Java they are left as they are unless `SKIP_STATELESS_CLEANUP=false`.
- SQL containers keep their database between runs, so tables persist until the container is removed.
- Each `/api/run` request is a new session, so it always starts a new container. That container stays until it expires.

| Container | Memory | CPUs |
|---|---|---|
| JavaScript, C/C++, Java | 512 MB (`DOCKER_MEMORY`) | 0.5 (`DOCKER_CPUS`) |
| Python | 2 GB (`DOCKER_MEMORY_PYTHON`) | 0.5 |
| SQL | 1 GB (`DOCKER_MEMORY_SQL`) | 0.5 |
| Notebook | 1 GB (`DOCKER_MEMORY_SQL`) | 1 (`DOCKER_CPUS_NOTEBOOK`) |

### Networks

Each session has its own bridge network, `coderunner-session-<id>`, so programs in one session can talk to each other, for example a socket server and its client. Containers are attached to this network only, which keeps them out of reach of other sessions.

- Every network gets a `/28` subnet from two pools, `10.201.0.0/16` and `10.202.0.0/16` by default, which allows 8192 networks at a time. Change them with `DOCKER_SUBNET_POOL1` and `DOCKER_SUBNET_POOL2` if they clash with your LAN.
- Subnets are handed out in rotation and released when the network is removed. If one turns out to be taken, the retry uses a different one.
- Empty networks older than 60 seconds are removed every 2 minutes, regardless of age when many pile up. Networks in use are left alone.

### Notebooks

Each open `.ipynb` file has a kernel: a Python process in its own container that lives until the user disconnects or shuts it down, so variables persist between cells. The server sends cells to its stdin and recognises output, images and errors by marker lines. Only the connection that started a kernel can use it.

### Logging

Only errors and startup, shutdown and client connection messages are printed to the terminal. Everything else goes to an in-memory buffer of 2000 entries, shown in the dashboard's Logs tab.

## Client

Located in `client/src/`.

| File | Responsibility |
|---|---|
| `App.tsx` | Routes (`/editor`, `/admin`), page layout, choosing which files a run sends |
| `stores/useEditorStore.ts` | All files, tabs and console output (Zustand) |
| `lib/socket.ts` | The one Socket.IO connection; writes incoming output to the store |
| `hooks/useSocket.ts` | Run, stop and stdin |
| `hooks/useNotebookKernel.ts` | Notebook kernel events |
| `components/Workspace.tsx`, `MobileWorkspace.tsx` | File tree above and below 1024 px |
| `components/CodeEditor.tsx` | Tabs and Monaco; switches to the notebook editor or file preview by file type |
| `components/Console.tsx` | One console per executed file |
| `components/AdminPage.tsx`, `components/admin/` | Admin dashboard, loaded on demand |

Files are kept in the browser's IndexedDB, survive a page reload, and are cleared when a new browser tab is opened. Limits are 500 KB per file and 4 MB per workspace.

## API

### HTTP

| Endpoint | Description |
|---|---|
| `GET /api/health` | `{ status, uptime }`; used by the Compose health check |
| `GET /health` | Status, version, environment and time. Not proxied by nginx |
| `POST /api/run` | `{ language, files }` → `{ stdout, stderr, exitCode, executionTime }` |

```bash
curl -X POST http://localhost:3000/api/run -H 'Content-Type: application/json' \
  -d '{"language":"python","files":[{"name":"main.py","path":"main.py","content":"print(1)","toBeExec":true}]}'
```

Admin endpoints need the `X-Admin-Key` header and answer 401 without it.

| Endpoint | Description |
|---|---|
| `GET /admin/stats` | Queue, containers, networks, clients and system load |
| `GET /admin/pipeline-metrics` | Execution times by percentile and language |
| `GET /admin/logs` | Log buffer; filter with `level`, `category`, `search`, `limit`, `sinceId` |
| `GET /admin/metrics/today`, `/admin/metrics/:date` | Metrics for a day (`YYYY-MM-DD`), kept for 30 days |
| `GET /admin/snapshots`, `/admin/history` | Snapshots taken each minute; recent requests |
| `GET /admin/report/download` | A day's metrics as CSV |
| `POST /admin/reset` | Reset metrics |
| `POST /admin/run-load-test` | Start a load test |
| `GET /admin/load-test-reports`, `GET` / `DELETE .../:id` | Saved load test reports |

### Socket.IO events

| Client → server | Payload |
|---|---|
| `run` | `{ sessionId, language, files }` |
| `input` | Text for the running program's stdin |
| `stop` | `{ sessionId }` |
| `kernel:start` | `{ notebookId, language }` |
| `kernel:execute` | `{ kernelId, cellId, code }` |
| `kernel:interrupt`, `kernel:restart`, `kernel:shutdown` | `{ kernelId }` |
| `loadtest:start`, `loadtest:stop` | `{ intensity, languages }`, `{ testId }` |

| Server → client | Payload |
|---|---|
| `output` | `{ sessionId, type, data }`, where `type` is `stdout`, `stderr` or `system` |
| `exit` | `{ sessionId, code, executionTime }`; `code` is -1 after `stop` |
| `kernel:started`, `kernel:status`, `kernel:output`, `kernel:execution_started`, `kernel:cell_complete` | Kernel progress |
| `kernel:interrupted`, `kernel:restarted`, `kernel:shutdown_complete`, `kernel:error` | Kernel results |
| `loadtest:started`, `loadtest:progress`, `loadtest:complete`, `loadtest:error` | Load test progress |

## Configuration

Settings are environment variables. [server/.env.example](../server/.env.example) describes them and `server/src/config.ts` holds the defaults. The server refuses to start if a subnet pool is malformed, or if `NODE_ENV=production` and `ADMIN_KEY` is not set.

## Security

CodeRunner runs whatever code its users submit and needs access to the Docker socket, which is equivalent to root on the host. Treat it as a tool for a trusted network, such as a lab, and not as a public service.

### What is in place

- Code runs in containers with memory and CPU limits, as a non-root user except in SQL containers.
- Sessions cannot connect to each other's containers, because each session has its own network.
- File names may contain only letters, digits and `. _ - /`. Absolute paths and `..` are rejected. A run is limited to 50 files and 10 MB in total.
- File names are quoted before they reach a shell.
- Rate limits: 10 runs per 10 seconds per browser connection, and 30 `/api/run` requests per minute per IP address.
- Admin endpoints require a key, sent only as a header.
- A notebook kernel can be used only by the connection that started it.

### Known gaps

- **There is no user authentication.** Anyone who can open the page can run code.
- **Containers have outbound network access**, including to your LAN.
- **Browser runs have no time limit.** `/api/run` gives up after 30 seconds. In both cases, and after Stop, only the output stream is closed: the program keeps running until its container is removed.
- **Load tests can be started without the admin key** through the `loadtest:start` event.
- **The `/api/run` limit is easy to avoid or share.** Requests with the header `x-load-test: true` skip it. Behind nginx, all clients count as one address.

## Possible future work

- Running on more than one Docker host
- A distributed task queue
- Monitoring and alerting outside the process
