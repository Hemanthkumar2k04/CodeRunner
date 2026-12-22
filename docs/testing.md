# Testing Guide

## Running tests

Both suites, installing dependencies if they are missing:

```bash
./scripts/run-tests.sh
```

| | Server (Jest) | Client (Vitest) |
|---|---|---|
| Directory | `server/` | `client/` |
| All tests | `npm test` | `npm run test:run` |
| Watch mode | `npm run test:watch` | `npm test` |
| Coverage | `npm run test:coverage` | `npm run test:coverage` |
| One file | `npx jest src/pool.test.ts --forceExit` | `npx vitest run src/lib/file-utils.test.ts` |
| One test | add `-t "name"` | add `-t "name"` |
| Types | `npx tsc --noEmit` | `npm run build` |
| Lint | not set up | `npm run lint` |

There is no CI, so run these before opening a pull request.

## Server tests

Tests sit next to the code in `server/src/*.test.ts`. They do not need Docker: `dockerode` or `dockerClient.ts` is replaced with a stand-in.

| File | Covers |
|---|---|
| `networkManager.subnets.test.ts` | Subnet reuse, release, clashes and custom pools, against a fake Docker that rejects overlaps |
| `pool.cleanup.test.ts` | The cleanup job removes unknown containers but not ones that are still starting |
| `pool.isolation.test.ts` | Containers join only their own session's network, and stay connected during bulk cleanup |
| `networkManager.test.ts` | Network names, metrics and statistics |
| `pool.test.ts` | Pool metrics and statistics |
| `dockerClient.test.ts` | Docker API calls |
| `config.test.ts` | Defaults and validation of settings |
| `adminMetrics.test.ts`, `pipelineMetrics.test.ts` | Metrics and percentiles |
| `testRunner.test.ts` | Starting and stopping load tests |

`index.ts` has no tests. That includes the execution queue, file validation, the run commands and all socket events, so check changes there by running the app.

Things to know:

- Use `--forceExit` when running a single file. Importing `adminMetrics.ts` starts timers that otherwise keep Jest from exiting.
- `testRunner.test.ts` starts the real load tester against `localhost:3000`. Stop your development server first.
- Jest is configured with `resetMocks`, which clears `jest.fn()` implementations before every test. Set them in `beforeEach`, or use plain functions in `jest.mock` factories.

## Client tests

> [!WARNING]
> The client tests do not test the client. None of them import anything from `client/src`; each one checks a copy of the logic written inside the test file. They pass even when the application is broken.

Until they are rewritten, check client changes with `npm run build`, `npm run lint` and in the browser. New tests should import the module they test.

## Load tests

Load tests send many simultaneous requests to `POST /api/run` on a running server.

```bash
./scripts/run-load-tests.sh [light|moderate|heavy] [languages]
./scripts/run-load-tests.sh light python,cpp
```

| Intensity | Connections | Duration per program |
|---|---|---|
| `light` | 10 | 30 s |
| `moderate` (default) | 50 | 60 s |
| `heavy` | 100 | 90 s |

The script looks for a server on port 3000 (local development), then on 3101 (Docker Compose). To test another address, call the runner directly:

```bash
node server/tests/run-tests.js light --languages=python --server=http://localhost:3000
```

Two programs run for each language, one simple and one complex, picked at random from `server/tests/programs/`. The languages are Python, JavaScript, Java and C++ by default. SQL is left out because every request would start a new PostgreSQL server; add it with `sql` in the language list.

Reports are saved in `server/tests/reports/` and shown in the dashboard's Load Tests tab, where you can also start tests. Tests started from the dashboard always use port 3000.

### Reading the results

Every `/api/run` request starts a new container, so load tests measure cold starts. Users in the browser reuse containers and see faster runs.

If results are poor:

1. Check `docker stats` for CPU or memory pressure.
2. Look at the Metrics tab, or `GET /admin/pipeline-metrics`, for execution times by language.
3. Look at the Logs tab for container or network errors.
4. Adjust `MAX_CONCURRENT_SESSIONS`. A lower value can help on a small machine, because containers then compete less.

## Benchmark

`server/tests/performance.test.ts` measures one request at a time for each language. Despite its name it is a script, not a Jest test. With the server running on port 3000 and all images built:

```bash
cd server && npx ts-node tests/performance.test.ts
```

It **replaces** [performance.md](performance.md) with the new results, so restore the explanatory text there afterwards.

## Troubleshooting

| Problem | Likely cause |
|---|---|
| Jest prints results but does not exit | Run it with `--forceExit` |
| Server exits with "Docker daemon is not running or not accessible" | Start Docker, or add your user to the `docker` group |
| Runs fail with "No such image" | Build the runtime images with `./setup.sh --skip-deps` |
| "Permission denied" when a program saves a file, or when C, C++ or Java compiles | The images predate the fix to who owns `/app`. [Rebuild them](../README.md#docker-compose-recommended) |
| Load test says no server is running | Start one with `cd server && npm run dev`, or `./setup.sh --docker` |
