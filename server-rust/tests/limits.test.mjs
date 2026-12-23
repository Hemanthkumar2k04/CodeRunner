import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { request, startServer, until } from './support.mjs';

const server = await startServer({
    PORT: 3057,
    RUN_TIME_LIMIT_SECONDS: 8,
    MAX_CONCURRENT_SESSIONS: 2,
    MAX_QUEUE_SIZE: 3,
    QUEUE_TIMEOUT: 4000,
    RATE_LIMIT_SOCKET_RUN: 8,
    RATE_LIMIT_API_RUN: 20,
    SESSION_TTL: 3000,
});
const python = (content) => request('python', 'main.py', content);
const WAIT = 'print("up", flush=True)\ninput()';

test('runs wait their turn, people before scripts', async () => {
    const clients = [];
    for (let i = 0; i < 5; i++) clients.push(await server.open());
    const running = clients.slice(0, 2).map((client) => client.run(WAIT));
    for (const run of running) await run.printed('up');

    const order = [];
    const script = server.post(python('print("script")')).then((result) => order.push(result.stdout));
    await sleep(200);
    const [first, second] = clients.slice(2, 4).map((client) => client.run('print("person")'));
    await until(() => first.system.includes('Waiting') && second.system.includes('Waiting'), 'the note that they wait');

    // Two run and three wait, so this one is one too many.
    const extra = await clients[4].run('print("person")').finished();
    assert.match(extra.stderr, /server is busy/);
    assert.equal((await server.post(python('print(1)'))).status, 503);

    // Stop works while waiting.
    second.stop();
    await second.finished();
    assert.deepEqual([second.exit.code, second.stdout], [-1, '']);

    first.finished().then((run) => order.push(run.stdout));
    clients[0].input('\n');
    await script;
    assert.deepEqual(order, ['person\n', 'script\n']);
    running[1].stop();
    await running[1].finished();
    clients.forEach((client) => client.close());
});

test('a user waits once, not for every program', async () => {
    const clients = [await server.open(), await server.open(), await server.open()];
    const running = clients.slice(0, 2).map((client) => client.run(WAIT));
    for (const run of running) await run.printed('up');
    assert.equal((await clients[0].run('print("second")').finished()).stdout, 'second\n');
    const late = [1, 2].map(() => clients[2].run(WAIT));
    await until(() => late.every((run) => run.system.includes('Waiting')), 'the note that they wait');
    // The slot is free only when both programs of a user have ended.
    const other = clients[0].run(WAIT);
    await other.printed('up');
    running[0].stop();
    await running[0].finished();
    await sleep(500);
    assert.deepEqual(late.map((run) => run.stdout), ['', '']);
    other.stop();
    for (const run of late) await run.printed('up');
    clients.forEach((client) => client.close());
});

test('gives up after waiting too long', async () => {
    const clients = [await server.open(), await server.open(), await server.open()];
    const running = clients.slice(0, 2).map((client) => client.run(WAIT));
    for (const run of running) await run.printed('up');
    const asked = Date.now();
    const late = await clients[2].run('print(1)').finished();
    assert.match(late.stderr, /server is busy/);
    assert.ok(Date.now() - asked >= 4000);
    clients.forEach((client) => client.close());
    // Those who left do not keep their slots.
    const next = await server.open();
    assert.equal((await next.run('print(1)').finished()).stdout, '1\n');
    next.close();
});

test('limits how fast and how much one person can run', async () => {
    const client = await server.open();
    const runs = Array.from({ length: 9 }, () => client.run(WAIT));
    await until(() => runs.filter((run) => run.exit).length === 4, 'the runs that are too many');
    assert.equal(runs.filter((run) => /Too many of your programs/.test(run.stderr)).length, 3);
    assert.equal(runs.filter((run) => /Rate limit exceeded/.test(run.stderr)).length, 1);
    client.close();
});

test('HTTP returns everything at once', async () => {
    const { executionTime, ...result } = await server.post(python('import sys\nprint(repr(sys.stdin.read()))\nprint("oops", file=sys.stderr)\nsys.exit(3)'));
    assert.deepEqual(result, { status: 200, stdout: "''\n", stderr: 'oops\n', exitCode: 3 });
    assert.ok(executionTime > 0);
    const endless = await server.post(python('import time\ntime.sleep(60)'));
    assert.equal(endless.exitCode, -1);
    assert.match(endless.stderr, /ran for more than 8 seconds/);
});

test('HTTP explains bad requests', async () => {
    assert.match((await server.post(request('cobol', 'a.cob', ''))).error, /Unsupported language 'cobol'/);
    for (const body of [{}, python(''), { ...python(''), files: [] }, request('python', '../a.py', '')].filter((_, i) => i !== 1)) {
        const result = await server.post(body);
        assert.ok(result.status >= 400 && result.status < 500 && result.error, JSON.stringify(result));
    }
});

test('ends the program when the caller hangs up', async () => {
    await until(() => server.containers().length === 0, 'an empty start');
    const caller = new AbortController();
    const call = server.post(python('import time\ntime.sleep(60)'), { signal: caller.signal });
    await until(() => server.containers().length === 1, 'the container');
    await sleep(500);
    caller.abort();
    await assert.rejects(call);
    await until(() => server.left().length === 0, 'cleanup', 6000); // before the time limit
});

test('removes containers that are not used for a while', async () => {
    const client = await server.open();
    await client.run('print(1)').finished();
    const [box] = server.containers();
    await client.run('print(1)').finished();
    assert.deepEqual(server.containers(), [box], 'it was not reused');
    await until(() => server.containers().length === 0, 'the container to go', 8000);
    assert.equal((await client.run('print(2)').finished()).stdout, '2\n');
    client.close();
});

test('HTTP has a rate limit', async () => {
    const statuses = [];
    while (statuses.length < 21 && statuses.at(-1) !== 429) statuses.push((await server.post({})).status);
    assert.equal(statuses.at(-1), 429);
});

test('cleans up on shutdown, with runs in progress and in line', async () => {
    const clients = await Promise.all(Array.from({ length: 4 }, () => server.open()));
    const runs = clients.map((client) => client.run(WAIT));
    await until(() => runs.filter((run) => run.stdout).length === 2, 'two running programs');
    assert.equal(await server.stop(), 0);
    assert.deepEqual(server.left(), []);
    assert.doesNotMatch(server.log(), /panicked|ERROR/);
});
