# Architecture

How CodeRunner is put together, and what happens when someone presses Run. For the parts of the server and the reasons behind them, see [its README](../server-rust/README.md#how-it-works).

## Overview

```
Browser ──── HTTP + Socket.IO ────► Server ──── Docker API ────► Containers
             the page, runs,        (Rust)                       one network per user,
             notebooks                                           offline unless switched on
```

- The **client** is a React page with an editor, a file tree and a console. The server sends it, so there is nothing to install on the PCs.
- The **server** checks who may connect, queues the runs and controls Docker.
- **Containers** run the programs. There is one image per language, and a small one, `network-runtime`, for the network of each user.

| Setup | Address | |
|---|---|---|
| In a lab | `:3000` | The server runs directly on the machine |
| Docker Compose | `localhost:3101` | For trying it out, on the same computer only |
| Development | `localhost:5173` | Vite serves the client and passes `/api` and `/socket.io` on to the server on `:3000` |

The server keeps its state in memory: queue, sessions, notebooks and the internet switch. A restart ends all programs and forgets notebook variables.

## What happens on Run

1. The client sends `run` with the file to run, the other files of that language, and data files such as `.csv`.
2. The server checks the files and the rate limit.
3. The user waits in the queue, unless another of their programs is already running.
4. The server takes a clean container of that language, or creates one, together with the user's network if this is their first run.
5. It copies the files to `/app` and starts the program.
6. Output goes to the browser in batches, every 50 ms at most. What the user types goes to the program.
7. When the program ends, or Stop or a limit ends it, the server kills everything that is left in the container, empties it, and only then reports the exit code.

`POST /api/run` does the same, but returns everything in one answer.

| Language | Image | What runs |
|---|---|---|
| `python` | Python 3.12 with numpy, pandas, matplotlib, scipy, scikit-learn, seaborn, pillow | The file |
| `javascript` | Node.js 18 | The file |
| `java` | JDK 17 | Compiles the folder of the file and those below it, then runs the class of the file |
| `cpp` (also C) | Alpine with GCC | Compiles the files in the folder of the file, then runs the result |
| `sql` | PostgreSQL 15 | The file, with `psql`, on a database of the user's own. Tables stay until the container has been unused for 15 minutes |

## Networks

Each user has a network of their own, and the programs of one user share one address. So a server and a client program of the same user find each other through `localhost`, and never meet those of other users.

These networks are isolated: they lead nowhere, not even to the machine itself. When the internet is switched on, each user's address is also connected to one shared network with a way out. A firewall inside it, which programs cannot change, blocks

- private and other special addresses, which includes the college network,
- the addresses in `ALLOWED_NETWORKS`,
- the server and all other users, and
- IPv6.

Looking up names (port 53) is the only exception. If the firewall cannot be loaded, the address container stops, and the program does not start. If the internet cannot be switched off for a user, their next program does not start either.

Databases never get internet, as they have to accept connections from the network.

Each network takes a `/24` out of `10.201.0.0/16` and `10.202.0.0/16`, enough for 3840 at a time. If your network uses these ranges, change `DOCKER_SUBNET_POOL1` and `DOCKER_SUBNET_POOL2`.

## Client

Located in `client/src/`.

| File | Job |
|---|---|
| `App.tsx` | Page layout, and which files a run sends |
| `stores/useEditorStore.ts` | Files, tabs and console output |
| `stores/useServerStore.ts` | What the server says about itself: whether programs have internet |
| `lib/socket.ts` | The one Socket.IO connection |
| `lib/console.ts` | Puts the output of a program and what was typed for it on lines, as a terminal does. The server has none for programs |
| `lib/monaco.ts` | The editor and its workers. Import `Editor` from here, because the package itself loads them from the internet |
| `hooks/useSocket.ts`, `hooks/useNotebookKernel.ts` | Run, Stop and input; notebooks |
| `components/CodeEditor.tsx`, `NotebookEditor.tsx`, `Console.tsx` | Editor, notebook, console |
| `components/Workspace.tsx`, `MobileWorkspace.tsx` | File tree, above and below 1024 px |

Files are kept in the browser (IndexedDB). They survive a reload, but **a new tab deletes them**; the plan moves them to the server. Limits are 500 KB per file and 4 MB in total.

## API

| HTTP | |
|---|---|
| `GET /api/health` | `{ status, uptime }` |
| `POST /api/run` | `{ language, files }` → `{ stdout, stderr, exitCode, executionTime }`. At most 30 seconds |

```bash
curl http://localhost:3000/api/run -H 'Content-Type: application/json' -d '{"language":"python","files":[{"name":"main.py","path":"main.py","content":"print(1)","toBeExec":true}]}'
```

| Socket.IO, client → server | |
|---|---|
| `run` | `{ sessionId, language, files }`. The client chooses the ID of the run |
| `input` | Two values: the text, and the `sessionId` of the run it is for |
| `stop` | `{ sessionId }` |
| `kernel:start` | `{ notebookId, language }` |
| `kernel:execute` | `{ kernelId, cellId, code }` |
| `kernel:interrupt`, `kernel:restart`, `kernel:shutdown` | `{ kernelId }` |

| Socket.IO, server → client | |
|---|---|
| `internet` | `{ on }`, after connecting and on every change |
| `output` | `{ sessionId, type, data }`; the type is `stdout`, `stderr` or `system` |
| `exit` | `{ sessionId, code, executionTime }`; the code is -1 if the server ended the program |
| `kernel:started`, `kernel:status`, `kernel:execution_started`, `kernel:output`, `kernel:cell_complete` | Progress of a notebook |
| `kernel:interrupted`, `kernel:restarted`, `kernel:shutdown_complete`, `kernel:error` | Answers to requests |

## Security

CodeRunner runs whatever its users write, and it needs access to Docker, which equals root rights on the machine. Use it on a trusted network only.

**What is in place**

- Addresses outside `ALLOWED_NETWORKS` get an error page and nothing else. The server looks at the connection itself and ignores headers such as `X-Forwarded-For`. Programs cannot connect to the server either.
- Pages of other websites cannot use the server through a visitor's browser: requests must come from its own page.
- Programs are offline unless the internet is on, and even then cannot reach the college network, the server or other users.
- Only someone with an account on the server machine can switch the internet: the user who runs the server, or root.
- Programs do not run as root, and have limits on memory, CPU, processes, time and output.
- File names may contain only certain characters, and cannot lead out of the work folder. A run has at most 50 files and 10 MB.
- The page loads and runs nothing from elsewhere (Content Security Policy). HTML from notebooks is not shown.

**What is not**

- **There are no accounts.** Whoever may connect can run code.
- **The connection is not encrypted.** Others on the same network could read along.
- **An address is not proof of a place.** Someone in the college could pass the connection on to the outside.
- **Name lookups can carry data out** while the internet is on, also to the college's own name server.
- **Containers share the kernel of the machine.** A flaw in it could let a program out, so keep the system and Docker up to date.
