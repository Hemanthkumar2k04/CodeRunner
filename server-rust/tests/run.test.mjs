import assert from 'node:assert/strict';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startServer, until } from './support.mjs';

const TIME_LIMIT = 9;
const IDLE_LIMIT = 4;
const OUTPUT_LIMIT = 1_000_000;

const server = await startServer({
    PORT: 3055,
    DOCKER_MEMORY_PYTHON: '256m',
    RUN_TIME_LIMIT_SECONDS: TIME_LIMIT,
    RUN_IDLE_LIMIT_SECONDS: IDLE_LIMIT,
    RUN_OUTPUT_LIMIT_BYTES: OUTPUT_LIMIT,
});
const { docker, containers, networks } = server;

test('shows output, errors and the exit code', async () => {
    const client = await server.open();
    const run = await client.run('import sys\nprint("héllo 日本 🦀")\nprint("oops", file=sys.stderr)\nsys.exit(3)').finished();
    assert.equal(run.stdout, 'héllo 日本 🦀\n');
    assert.equal(run.stderr, 'oops\n');
    assert.equal(run.exit.code, 3);
    assert.ok(run.exit.executionTime > 0);

    const crash = await client.run('1/0').finished();
    assert.match(crash.stderr, /ZeroDivisionError/);
    assert.equal(crash.exit.code, 1);
    client.close();
});

test('sends output while the program runs', async () => {
    const client = await server.open();
    const run = await client.run('import time\nfor i in range(4):\n  print(i)\n  time.sleep(0.4)').finished();
    assert.equal(run.stdout, '0\n1\n2\n3\n');
    assert.ok(run.events.length >= 4, `only ${run.events.length} separate updates`);
    assert.ok(run.events.at(-1).at - run.events[0].at > 1000);
    client.close();
});

test('passes on typed input, in order', async () => {
    const client = await server.open();
    const run = client.run('name = input("Name: ")\nprint("Hi", name)\nprint(sum(int(input()) == i for i in range(500)))');
    await run.printed('Name: '); // without a newline
    client.input('Ada\n');
    await run.printed('Hi Ada');
    for (let i = 0; i < 500; i++) client.input(`${i}\n`);
    await run.finished();
    assert.equal(run.stdout, 'Name: Hi Ada\n500\n');
    client.close();
});

const LIST_PROCESSES = `
import os, time
def names():
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try: yield open(f"/proc/{pid}/cmdline").read().replace("\\0", " ").strip() or "zombie"
        except OSError: pass
print([n for n in names() if "sleep 86400" not in n and "main.py" not in n])`;

test('Stop ends the program and everything it started', async () => {
    const client = await server.open();
    const run = client.run(`
import signal, subprocess, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
for i in range(3): subprocess.Popen(["sleep", "300"], start_new_session=True)
print("started")
while True: time.sleep(1)`);
    await run.printed('started');
    const [box] = containers();
    assert.equal(docker('top', box).filter((line) => /sleep 300/.test(line)).length, 3);

    const asked = Date.now();
    run.stop();
    await run.finished();
    assert.equal(run.exit.code, -1);
    assert.ok(Date.now() - asked < 2000, `took ${Date.now() - asked} ms`);
    assert.equal(docker('top', box).filter((line) => /sleep 300|main\.py/.test(line)).length, 0);

    // The same container is used again, and nothing is left in it.
    const next = await client.run(LIST_PROCESSES).finished();
    assert.equal(next.stdout, '[]\n');
    assert.deepEqual(containers(), [box]);
    client.close();
});

test('Stop works before the program has started', async () => {
    const client = await server.open();
    const run = client.run('import time\nprint("ran")\ntime.sleep(4)');
    run.stop();
    await run.finished();
    assert.equal(run.exit.code, -1);
    assert.equal(run.stdout, '');
    client.close();
});

test('Stop ends a fork bomb', async () => {
    const client = await server.open();
    const run = client.run('import os\nprint("go", flush=True)\nwhile True:\n  try: os.fork()\n  except OSError: pass');
    await run.printed('go');
    await sleep(1000);
    run.stop();
    await run.finished(20_000);
    assert.equal(run.exit.code, -1);
    assert.equal((await client.run('print("fine")').finished()).stdout, 'fine\n');
    client.close();
});

test('ends a program when nobody types and nothing is printed', async () => {
    const [left, away, typing, printing, endless] = await Promise.all(Array.from({ length: 5 }, () => server.open()));
    const loop = 'import time\nfor i in range(6):\n  time.sleep(1.2)\n  print(i)';
    const runs = {
        // Someone who never answers, and someone who leaves halfway.
        left: left.run('input("Name: ")'),
        away: away.run('input()\nprint("Hi")\ninput()'),
        // These take longer than the idle limit, but something happens all the time.
        typing: typing.run('for _ in range(6): input()\nprint("done")'),
        printing: printing.run(loop),
        // This one never stops by itself.
        endless: endless.run(loop.replace('range(6)', 'iter(int, 1)')),
    };
    for (let i = 0; i < 6; i++) {
        await sleep(1200);
        typing.input('x\n');
        if (i === 1) away.input('x\n');
    }
    await Promise.all(Object.values(runs).map((run) => run.finished()));

    const seconds = (run) => run.exit.executionTime / 1000;
    for (const run of [runs.left, runs.away]) {
        assert.match(run.stderr, /nothing was typed or printed for 4 seconds/);
        assert.equal(run.exit.code, -1);
    }
    assert.ok(seconds(runs.left) >= IDLE_LIMIT && seconds(runs.left) < IDLE_LIMIT + 1.5, `${seconds(runs.left)} s`);
    assert.ok(seconds(runs.away) >= IDLE_LIMIT + 2.4, 'typing did not restart the clock');
    assert.deepEqual([runs.typing.stdout, runs.typing.exit.code], ['done\n', 0], runs.typing.stderr);
    assert.deepEqual([runs.printing.stdout, runs.printing.exit.code], ['0\n1\n2\n3\n4\n5\n', 0], runs.printing.stderr);
    for (const run of [runs.typing, runs.printing]) assert.ok(seconds(run) > IDLE_LIMIT + 2);
    assert.match(runs.endless.stderr, /ran for more than 9 seconds/);
    [left, away, typing, printing, endless].forEach((client) => client.close());
});

test('ends a program that prints without end', async () => {
    const client = await server.open();
    const run = await client.run('while True: print("x" * 99)').finished();
    assert.match(run.stderr, /printed more than/);
    assert.ok(run.stdout.length >= OUTPUT_LIMIT && run.stdout.length < OUTPUT_LIMIT * 1.2, `${run.stdout.length} bytes`);
    client.close();
});

test('loses no output when a lot is printed at once', async () => {
    const client = await server.open();
    const run = await client.run('import sys\nfor i in range(120_000): print(i, file=sys.stderr if i % 10_000 == 0 else sys.stdout)').finished();
    assert.equal(run.exit.code, 0, run.stderr);
    const expected = Array.from({ length: 120_000 }, (_, i) => i);
    assert.equal(run.stdout, expected.filter((i) => i % 10_000).map((i) => `${i}\n`).join(''));
    assert.equal(run.stderr, expected.filter((i) => i % 10_000 === 0).map((i) => `${i}\n`).join(''));
    client.close();
});

test('loses no output when it switches between output and errors', async () => {
    // Every switch is a message of its own, far more than the connection can queue.
    const client = await server.open();
    const run = await client.run('import sys\nfor i in range(6000): print(i, file=[sys.stdout, sys.stderr][i % 2])').finished();
    const lines = (rest) => Array.from({ length: 3000 }, (_, i) => `${2 * i + rest}\n`).join('');
    assert.equal(run.stdout, lines(0));
    assert.equal(run.stderr, lines(1));
    client.close();
});

test('explains when a program runs out of memory', async () => {
    const client = await server.open();
    const run = await client.run('x = []\nwhile True: x.append(bytearray(10_000_000))').finished();
    assert.equal(run.exit.code, 137);
    assert.match(run.stderr, /too much memory/);
    client.close();
});

test('gives each run its own files and no others', async () => {
    const client = await server.open();
    const files = { 'lib/deep/util.py': 'X = 42', 'data.csv': 'a,b\n' };
    const first = await client.run(`
from lib.deep.util import X
open("data.csv", "a").write("1,2\\n")
open("lib/deep/new.txt", "w").write("hi")
open("out.txt", "w").write("hi")
open("/tmp/kept", "w").write("hi")
print(X, repr(open("data.csv").read()))`, { files }).finished();
    assert.equal(first.stdout, "42 'a,b\\n1,2\\n'\n", first.stderr);
    const second = await client.run('import os\nprint(os.listdir(), os.listdir("/tmp"))').finished();
    assert.equal(second.stdout, "['main.py'] []\n");
    client.close();
});

test('runs two programs side by side', async () => {
    const client = await server.open();
    const slow = client.run('import time\nprint("slow", flush=True)\ntime.sleep(3)\nprint("done")');
    await slow.printed('slow');
    const other = client.run('print("other", flush=True)\ninput()');
    await other.printed('other');
    other.stop();
    await other.finished();
    assert.equal((await slow.finished()).stdout, 'slow\ndone\n', 'stopping one run ended the other');
    client.close();
});

test('keeps sessions apart', async () => {
    const [a, b] = [await server.open(), await server.open()];
    const before = new Set(containers());
    const web = a.run('import http.server as h\nprint("up", flush=True)\nh.HTTPServer(("0.0.0.0", 8000), h.SimpleHTTPRequestHandler).serve_forever()');
    await web.printed('up');
    const box = containers().find((id) => !before.has(id));
    const attached = JSON.parse(docker('inspect', box, '--format', '{{json .NetworkSettings.Networks}}')[0]);
    assert.equal(Object.keys(attached).length, 1);
    const [{ IPAddress }] = Object.values(attached);
    const probe = `import urllib.request as u\ntry: print(u.urlopen("http://${IPAddress}:8000", timeout=2).status)\nexcept OSError: print("blocked")`;
    assert.equal((await b.run(probe).finished()).stdout, 'blocked\n');
    assert.equal((await a.run(probe).finished()).stdout, '200\n');
    a.close();
    b.close();
});

test('refuses bad requests and carries on', async () => {
    const client = await server.open();
    assert.match((await client.run('', { path: '../main.py' }).finished()).stderr, /Validation Error/);
    assert.match((await client.run('', { language: 'cobol' }).finished()).stderr, /cobol/);
    const errors = [];
    client.socket.on('error', (error) => errors.push(error.sessionId));
    const nonsense = [undefined, null, 5, {}, { sessionId: 'mine', files: 'x' }];
    for (const data of nonsense) {
        for (const event of ['run', 'input', 'stop']) client.socket.emit(event, data);
    }
    await until(() => errors.length === nonsense.length, 'an error for each malformed run');
    assert.equal(errors.at(-1), 'mine');
    assert.equal((await client.run('print("ok")').finished()).stdout, 'ok\n');
    client.close();
});

test('accepts the largest workspace the client allows', async () => {
    const client = await server.open();
    const files = Object.fromEntries(Array.from({ length: 8 }, (_, i) => [`d${i}.txt`, '"\n'.repeat(250_000)]));
    const run = await client.run('import glob, os\nprint(sum(os.path.getsize(f) for f in glob.glob("*.txt")))', { files }).finished();
    assert.equal(run.stdout, '4000000\n', run.stderr);
    client.close();
});

test('works without WebSockets', async () => {
    const client = await server.open({ transports: ['polling'] });
    const run = client.run('print(input())');
    client.input('polled\n');
    assert.equal((await run.finished()).stdout, 'polled\n');
    client.close();
});

test('removes everything when users leave, even in the middle of a run', async () => {
    server.closeClients();
    const [running, starting] = [await server.open(), await server.open()];
    await running.run('import time\nprint("up", flush=True)\ntime.sleep(300)').printed('up');
    starting.run('print(1)');
    await sleep(50);
    running.close();
    starting.close();
    await until(() => containers().length === 0 && networks().length === 0, 'cleanup');
});

test('removes everything on shutdown', async () => {
    const client = await server.open();
    await client.run('import time\nprint("up", flush=True)\ntime.sleep(300)').printed('up');
    assert.equal(await server.stop(), 0, server.log());
    assert.deepEqual([containers(), networks()], [[], []]);
    assert.doesNotMatch(server.log(), /panicked|ERROR/);
});
