# Performance Metrics

Benchmarks from March 2026, measured with `server/tests/performance.test.ts`. They show the order of magnitude to expect on a laptop, not current results. To measure your own machine, see [Benchmark](testing.md#benchmark).

## Hardware Specifications
Hardware - 1:
CPU - 12 cores (13th Gen Intel(R) Core(TM) i5-13420H)
RAM - 4.9 GB usable / 15.3 GB total

## Execution Times

One request at a time through `POST /api/run`, after one warm-up request per language. Each request starts a new container, so the times include container creation and, for SQL, starting PostgreSQL. Runs from the browser reuse containers and are faster after the first one.

| Language | Simple Execution | Complex Execution |
| :--- | :--- | :--- |
| python | 525 ms | 755 ms |
| javascript | 556 ms | 732 ms |
| cpp | 975 ms | 2885 ms |
| java | 3254 ms | 4343 ms |
| sql | 3514 ms | 4293 ms |
