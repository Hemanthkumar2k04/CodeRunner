// The internet switch. Programs never reach the college network, whatever its state.

import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { connect } from 'node:net';
import { networkInterfaces } from 'node:os';
import { after, test } from 'node:test';
import { startServer, until } from './support.mjs';

const server = await startServer({ PORT: 3064, RATE_LIMIT_SOCKET_RUN: 100, RATE_LIMIT_API_RUN: 100 });
const { docker } = server;
const NOTE = 'Programs cannot reach the internet right now.';

/** Whether this computer can connect somewhere. */
const reaches = (host, port) => new Promise((resolve) => {
    const socket = connect({ host, port, timeout: 3000 });
    const end = (result) => () => (socket.destroy(), resolve(result));
    socket.on('connect', end(true)).on('error', end(false)).on('timeout', end(false));
});
const online = await reaches('1.1.1.1', 443);
const needsInternet = { skip: !online && 'this computer has no internet' };

// Something on this computer that others in the network can reach.
const outside = Object.values(networkInterfaces()).flat().find((a) => a.family === 'IPv4' && !a.internal)?.address;
const neighbour = createServer((_, response) => response.end('hi')).listen(0, '0.0.0.0');
after(() => neighbour.close());

// Prints what it can reach, each on its own line.
const probe = (targets) => `
import socket
def reach(host, port):
    try: socket.create_connection((host, port), 3).close(); return "reached"
    except ConnectionRefusedError: return "reached, but refused"
    except OSError as e: return "failed"
for host, port in ${JSON.stringify(targets)}: print(host, reach(host, port))`;
const INTERNET = ['1.1.1.1', 443];
const NAME = ['example.com', 443];

// Says whether it is online now, and then whenever that changes.
const watch = `
import socket, time
last = None
while True:
    try: socket.create_connection(("1.1.1.1", 443), 1).close(); now = "online"
    except OSError: now = "offline"
    if now != last: print(now, flush=True)
    last = now
    time.sleep(0.05)`;

test('programs start offline, and the console says why they fail', async () => {
    const client = await server.open();
    await until(() => client.internet === false, 'the client to be told');
    assert.equal(await server.internet(), 'Programs cannot reach the internet.');

    const programs = [
        ['python', 'main.py', 'import urllib.request as u\nu.urlopen("https://example.com")'],
        ['python', 'raw.py', 'import socket\nsocket.create_connection(("1.1.1.1", 443), 2)'],
        ['javascript', 'main.js', 'fetch("https://example.com")'],
        ['java', 'Main.java', 'public class Main { public static void main(String[] a) throws Exception { new java.net.URL("https://example.com").openStream(); } }'],
        ['cpp', 'main.c', '#include <stdio.h>\n#include <arpa/inet.h>\nint main() { int s = socket(2, 1, 0); struct sockaddr_in a = {2, htons(80)}; inet_pton(2, "1.1.1.1", &a.sin_addr); if (connect(s, (void*)&a, sizeof a)) perror("connect"); }'],
    ];
    const runs = programs.map(([language, path, code]) => client.run(code, { language, path }));
    const { cell } = await client.notebook().then(async (notebook) => ({ cell: await notebook.run(programs[0][2]).finished() }));
    assert.ok(cell.stderr.includes(NOTE), JSON.stringify(cell));
    for (const [i, run] of runs.entries()) {
        await run.finished();
        assert.ok(run.stderr.endsWith(`${NOTE} It is switched off on this server.\n`), `${programs[i][1]}: ${JSON.stringify(run)}`);
    }
    const overHttp = await server.post({ language: 'python', files: [{ path: 'main.py', name: 'main.py', content: programs[0][2], toBeExec: true }] });
    assert.ok(overHttp.stderr.includes(NOTE), JSON.stringify(overHttp));

    // Other errors have nothing to do with it.
    const other = await client.run('import socket\nsocket.create_connection(("localhost", 5999))').finished();
    assert.match(other.stderr, /Connection refused/);
    assert.ok(!other.stderr.includes(NOTE));
    client.close();
});

test('nothing outside can be reached while it is off', async () => {
    const client = await server.open();
    const targets = [INTERNET, [outside ?? '192.168.0.1', neighbour.address().port], [outside ?? '192.168.0.1', 3064], ['host.docker.internal', 3064], ['169.254.169.254', 80]];
    const { stdout } = await client.run(`${probe(targets)}
import os
address = socket.gethostbyname(socket.gethostname())
start, last = address.rsplit(".", 1)
gateway = start + "." + str(int(last) // 32 * 32 + 1)
print("gateway", "failed, there is none" if gateway == address else reach(gateway, 3064))`).finished();
    assert.equal(stdout.match(/failed/g)?.length, targets.length + 1, stdout);
    client.close();
});

test('running programs notice the switch', needsInternet, async () => {
    const [ann, bob] = [await server.open(), await server.open()];
    const runs = [ann.run(watch), ann.run(watch), bob.run(watch)];
    const notebook = await bob.notebook();
    runs.push(notebook.run(watch));
    const show = (text) => Promise.all(runs.map((run) => until(() => run.stdout.endsWith(`${text}\n`), `${text}, got ${JSON.stringify(run.stdout)}`, 6000)));
    await show('offline');
    for (let round = 0; round < 2; round++) {
        assert.equal(await server.internet('on'), 'Programs can reach the internet.');
        await show('online');
        assert.deepEqual([ann.internet, bob.internet], [true, true]);

        const start = Date.now();
        assert.equal(await server.internet('off'), 'Programs cannot reach the internet.');
        await show('offline');
        assert.ok(Date.now() - start < 3000, 'an exam must not wait');
        assert.deepEqual([ann.internet, bob.internet], [false, false]);
    }
    ann.close();
    bob.close();
});

test('with the internet, but not the college network, this computer or other users', needsInternet, async () => {
    await server.internet('on');
    const bob = await server.open();
    await until(() => bob.internet === true, 'a new client to be told');
    const theirs = bob.run('import socket\ns = socket.socket()\ns.bind(("", 5000))\ns.listen()\nprint("ready", flush=True)\nwhile True: s.accept()');
    await theirs.printed('ready');
    const name = `label=coderunner.server=rust-3064`;
    const holder = docker('ps', '-q', '--filter', name, '--filter', 'label=coderunner.role=address').at(0);
    const bobs = docker('inspect', holder, '--format', '{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}').join(' ').trim().split(' ');
    assert.equal(bobs.length, 2, 'one address for the internet');

    const refused = [['host.docker.internal', 3064], ['169.254.169.254', 80], ...bobs.map((address) => [address, 5000])];
    if (outside) {
        assert.ok(await reaches(outside, neighbour.address().port), 'the test itself works');
        refused.push([outside, neighbour.address().port], [outside, 3064]);
    }
    const expect = (hosts) => `1.1.1.1 reached\nexample.com reached\n${hosts.map(([host]) => `${host} failed\n`).join('')}`;
    const ann = await server.open();
    const check = async (hosts) => assert.equal((await ann.run(probe([INTERNET, NAME, ...hosts])).finished()).stdout, expect(hosts));
    await check(refused);

    const overHttp = await server.post({ language: 'python', files: [{ path: 'main.py', name: 'main.py', content: probe([INTERNET, NAME, ...refused]), toBeExec: true }] });
    assert.equal(overHttp.stdout, expect(refused), overHttp.stderr);
    const database = await ann.run(`CREATE TABLE t (line text); COPY t FROM PROGRAM 'nc -w 2 1.1.1.1 443 </dev/null && echo reached || echo failed'; SELECT * FROM t;`, { language: 'sql', path: 'q.sql' }).finished();
    assert.match(database.stdout, /failed/, 'databases need no internet');

    // A restart of Docker must not lose the firewall.
    docker('kill', ...docker('ps', '-q', '--filter', name));
    await ann.run('print(1)').finished(); // may find a dead container
    await check(refused.filter(([host]) => !bobs.includes(host))); // she may have his address now
    ann.close();
    bob.close();
    await server.internet('off');
});

test('gets along with changes that were made without it', needsInternet, async () => {
    const network = 'coderunner-rust-3064-internet';
    const holders = () => docker('ps', '-q', '--filter', 'label=coderunner.server=rust-3064', '--filter', 'label=coderunner.role=address');
    server.closeClients();
    await until(() => holders().length === 0, 'cleanup');

    // As `docker system prune` does while nobody is connected.
    await server.internet('on');
    docker('network', 'rm', network);
    const client = await server.open();
    const run = client.run(watch);
    await run.printed('online');
    assert.equal(run.stdout.trim().split('\n').at(-1), 'online');

    // As if Docker had done something but reported an error.
    docker('network', 'disconnect', network, holders()[0]);
    await until(() => run.stdout.endsWith('offline\n'), 'offline');
    assert.equal(await server.internet('off'), 'Programs cannot reach the internet.');
    docker('network', 'connect', network, holders()[0]);
    await until(() => run.stdout.endsWith('\nonline\n'), 'online');
    assert.equal(await server.internet('on'), 'Programs can reach the internet.');
    assert.equal(await server.internet('off'), 'Programs cannot reach the internet.');
    await until(() => run.stdout.endsWith('offline\n'), 'offline');
    client.close();
});

test('a whole class at once', needsInternet, async () => {
    const clients = await Promise.all(Array.from({ length: 20 }, () => server.open()));
    const runs = clients.map((client) => client.run(watch));
    await Promise.all(runs.map((run) => run.printed('offline')));
    for (const state of ['on', 'off']) {
        const start = Date.now();
        await server.internet(state);
        await Promise.all(runs.map((run) => until(() => run.stdout.endsWith(`${state}line\n`), state)));
        console.log(`# 20 users ${state}: ${Date.now() - start} ms`);
    }
    // Quick changes, also for users who are just starting.
    const late = clients.map((client) => client.run(watch));
    await Promise.all(['on', 'off', 'on', 'off', 'on', 'off'].map((state) => server.internet(state)));
    const final = (await server.internet()).includes('cannot') ? 'offline\n' : 'online\n';
    await Promise.all([...runs, ...late].map((run) => run.printed('line')));
    // Not at one moment only, since a single connection may take too long.
    await Promise.all([...runs, ...late].map((run) => until(() => run.stdout.endsWith(final), final)));
    const holders = docker('ps', '-q', '--filter', 'label=coderunner.server=rust-3064', '--filter', 'label=coderunner.role=address');
    const networks = docker('inspect', ...holders, '--format', '{{len .NetworkSettings.Networks}}');
    assert.deepEqual(networks, clients.map(() => (final === 'online\n' ? '2' : '1')), 'what Docker says');
    await server.internet('off');
});

test('leaves nothing behind', async () => {
    server.closeClients();
    const isShared = (id) => docker('network', 'inspect', id, '--format', '{{.Name}}')[0].endsWith('-internet');
    await until(() => server.left().length <= 1, 'cleanup');
    assert.ok(server.left().every(isShared));
    await server.stop();
    assert.deepEqual(server.left(), []);
});
