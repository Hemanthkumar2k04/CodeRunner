<p align="center">
  <img width="512" height="111" alt="image" src="https://github.com/user-attachments/assets/db7696aa-0ef2-400d-84c5-a440536b3e12" />

</p>

# CodeRunner

A web-based code execution platform built for educational lab environments. Write, run, and test code directly in your browser — no compilers or runtimes to install.

## Features

- **Browser IDE** — Monaco editor with syntax highlighting and IntelliSense
- **Multi-Language** — Python, JavaScript, C/C++, Java, SQL, Python Notebooks
- **Real-Time** — WebSocket streaming of output with performance metrics
- **Containerized Execution** — code runs in Docker containers with CPU and memory limits, one set per connected user
- **Admin Dashboard** — live metrics, logs, load testing at `/admin`

## Quick Start

### Prerequisites

- [Docker](https://docs.docker.com/get-docker/) (with Compose V2)
- [Node.js](https://nodejs.org/) 20.19+ or 22.12+ *(local dev only; `.nvmrc` pins 24)*

---

### Docker Compose (recommended)

One command to build and run everything:

```bash
./setup.sh --docker
```

The app will be available at **http://localhost:3101**.

On the first start the backend builds the five language images in the background. The page loads before they are ready, so runs in a given language fail until its image is built. `docker images "*-runtime"` lists the images that are ready. The backend log only mentions builds that fail.

Or manually:

```bash
docker compose up --build -d
```

| Command | Description |
|---|---|
| `docker compose up -d` | Start containers |
| `docker compose down` | Stop containers |
| `docker compose logs -f` | Follow logs |
| `docker compose up --build -d` | Rebuild and start |

The backend only builds images that are missing. After an update that changes `runtimes/`, rebuild them:

```bash
for lang in python javascript java cpp postgres; do docker build -t $lang-runtime runtimes/$lang; done
```

---

### Local Development

```bash
# 1. Install deps and build runtime images (Windows: .\scripts\setup.ps1)
./setup.sh

# 2. Start backend (terminal 1)
cd server && npm run dev

# 3. Start frontend (terminal 2)
cd client && npm run dev
```

Frontend at `http://localhost:5173`, backend at `http://localhost:3000`. The backend does not reload on changes; restart it after editing server code.

## Configuration

Server settings are environment variables, documented in [server/.env.example](server/.env.example).

- **Local development:** copy it to `server/.env`. Without that file the defaults in `server/src/config.ts` apply.
- **Docker Compose:** `server/.env` is not used. Add settings to the `environment` section of the `backend` service in `docker-compose.yml`.

## Project Structure

```
CodeRunner/
├── client/              # React + Vite frontend
│   └── nginx.conf       # Nginx reverse proxy config
├── server/              # Express + TypeScript backend
│   ├── src/             # Server source code (unit tests alongside)
│   └── tests/           # Load tests and sample programs
├── server-rust/         # Rust replacement for server/, in progress (see its README)
├── runtimes/            # Docker images for each language
├── scripts/             # Utility scripts
│   ├── cleanup.sh       # Remove ALL CodeRunner containers/networks (see below)
│   ├── run-tests.sh     # Run all test suites
│   ├── run-load-tests.sh
│   └── setup.ps1        # Windows setup script
├── docs/                # Architecture, testing & performance docs
├── docker-compose.yml   # Production deployment
├── server.Dockerfile    # Backend container
├── client.Dockerfile    # Frontend container
└── setup.sh             # Setup script
```

> [!WARNING]
> `scripts/cleanup.sh` force-removes every container with `coderunner` in its name, including the Compose backend and frontend. Only run it when CodeRunner is stopped.

## Admin Dashboard

In local development, open **http://localhost:5173/admin** and enter the admin key. The default is `dev-admin-key-change-in-production`; set `ADMIN_KEY` in `server/.env` to change it.

Under Docker Compose the dashboard is not available from the browser: `client/nginx.conf` answers `/admin` with 403 on purpose. Remove those two `location` blocks and proxy `/admin/` to the backend if you want to expose it.

### Security Configuration

IMPORTANT: Before deploying, you **must** change the default admin key (`development_key` under Compose), using an environment variable or by editing `docker-compose.yml`.

**Option A: Environment Variable (Recommended)**
Create a `.env` file in the root or set it in your shell:
```bash
ADMIN_KEY=your_very_secure_secret_key
```

**Option B: Docker Compose**
Edit the `environment` section in `docker-compose.yml`:
```yaml
services:
  backend:
    environment:
      - ADMIN_KEY=your_very_secure_secret_key
```

Requests authenticate with the `X-Admin-Key` header (handled by the dashboard UI).

Read [Security](docs/architecture.md#security) before exposing CodeRunner beyond a trusted network.

## Testing

```bash
# Unit tests
cd server && npm test
cd client && npm run test:run

# All tests
./scripts/run-tests.sh

# Load tests, against a running server (also available in the admin dashboard)
./scripts/run-load-tests.sh light
```

See the [testing guide](docs/testing.md).

## Tech Stack

| Layer | Technology |
|---|---|
| Frontend | React, TypeScript, Vite, Monaco Editor |
| Backend | Node.js, Express, TypeScript, Socket.IO |
| Execution | Docker containers, queue system, container pools |
| Proxy | Nginx (gzip, caching, WebSocket) |

## Documentation

- [Architecture](docs/architecture.md)
- [Testing guide](docs/testing.md)
- [Performance](docs/performance.md)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## License

MIT — see [LICENSE](LICENSE).
