<p align="center">
  <img width="512" height="111" alt="image" src="https://github.com/user-attachments/assets/db7696aa-0ef2-400d-84c5-a440536b3e12" />

</p>

# CodeRunner

Write and run programs in the browser, for computer labs. One server on the local network has the compilers and libraries. The lab PCs need a browser and nothing else, not even the internet.

## Features

- **Python, JavaScript, Java, C, C++, SQL and Python notebooks**, with live output and typed input
- **Works without internet:** the server sends everything the page needs, including the editor
- **Programs are offline** until you [switch the internet on](#internet-for-programs)
- **Only the addresses you allow** can open it
- **Users are kept apart:** programs run in Docker containers with limits on memory, CPU, time and output, on a separate network for each user
- **A full class at once:** when the server is busy, runs wait in a queue

There are no user accounts: everybody who may open the page can use it, and files stay in the browser.

## Try it out

You need [Docker](https://docs.docker.com/get-docker/) 28 or newer, with Compose V2.

```bash
./setup.sh --docker
```

Then open **http://localhost:3101**. The first time takes several minutes. This setup can only be opened on the same computer. To stop it:

```bash
docker compose down
```

## In a lab

Here the server runs directly on a Linux machine, not in a container. That way it sees the real address of every PC and can tell which ones to refuse.

You need Docker 28 or newer, [Node.js](https://nodejs.org/) 20.19 or newer (only to build the page) and [Rust](https://rustup.rs/). Building needs the internet. Running does not.

### 1. Build it

```bash
sudo mkdir /opt/coderunner && sudo chown "$USER" /opt/coderunner
```

```bash
git clone https://github.com/Hemanthkumar2k04/CodeRunner.git /opt/coderunner
```

```bash
cd /opt/coderunner && ./setup.sh
```

### 2. Choose who may open it

Create `/etc/coderunner.env` with the addresses of your labs, separated by commas:

```
ALLOWED_NETWORKS=10.20.0.0/16, 10.30.4.0/24
```

Without this setting, every private address may connect (`10.…`, `172.16.…` to `172.31.…`, `192.168.…`). The server itself always may. [All settings](server-rust/README.md#settings)

### 3. Start it with the machine

```bash
sudo useradd --system --groups docker coderunner
```

```bash
sudo cp scripts/coderunner.service /etc/systemd/system/
```

```bash
sudo systemctl enable --now coderunner
```

The PCs open `http://<address of the server>:3000`. If the machine has a firewall, open port 3000 in it. To read the log, use `journalctl -u coderunner`; it also shows which addresses were refused.

> [!IMPORTANT]
> Do not put a reverse proxy such as nginx in front of it on the same machine. Every PC would look like the server itself, which may always connect.

### Internet for programs

Programs cannot reach anything but each other until you switch the internet on. This takes effect at once, also for programs that are running:

```bash
sudo /opt/coderunner/server-rust/target/release/coderunner-server internet on
```

Use `off` to switch it off again, or neither to see the current state. If you changed `PORT`, put `PORT=…` after `sudo`. Under Docker Compose, the command is `docker compose exec coderunner coderunner-server internet on`.

When it is on, programs reach the internet, but still not the college network, the server or other users. Databases stay offline. After a restart, the server goes back to the setting `INTERNET`, which is `off` unless you change it.

## Development

```bash
./setup.sh
```

```bash
cd server-rust && cargo run
```

In a second terminal:

```bash
cd client && npm run dev
```

Open **http://localhost:5173**. The page updates as you edit the client. After a change to the server, restart it.

| | |
|---|---|
| `client/` | The page: React, TypeScript, Vite, Monaco Editor |
| `server-rust/` | The server: Rust, axum, Socket.IO |
| `runtimes/` | The Docker images that programs run in |
| `docs/` | [Architecture](docs/architecture.md), [testing](docs/testing.md) |
| `scripts/run-tests.sh` | Runs all tests |
| `scripts/cleanup.sh` | Removes the containers and networks of programs, if a server left any behind |
| `scripts/coderunner.service` | Starts the server with the machine |
| `setup.sh`, `Dockerfile`, `docker-compose.yml` | Setup |

## Security

CodeRunner runs whatever its users write, and it needs access to Docker, which equals root rights on the machine. Give it a machine of its own on a trusted network, and never open it to the internet. [What protects it, and what does not](docs/architecture.md#security)

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

## License

MIT, see [LICENSE](LICENSE).
