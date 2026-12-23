// Programs that talk to each other: a user's programs share one address, as on a PC of
// their own, and cannot reach anyone else's.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { startServer, until } from './support.mjs';

// As many users at once as there are in the largest test, so that its second programs
// must share the slots of the first ones.
const USERS = 20;
const server = await startServer({ PORT: 3061, MAX_CONCURRENT_SESSIONS: USERS, RATE_LIMIT_SOCKET_RUN: 100 });
const { docker } = server;

const java = (client, name, body, throws = 'Exception') => client.run(`
import java.io.*; import java.net.*; import java.util.*;
public class ${name} {
  static BufferedReader reader(Socket s) throws IOException { return new BufferedReader(new InputStreamReader(s.getInputStream())); }
  static PrintWriter writer(Socket s) throws IOException { return new PrintWriter(s.getOutputStream(), true); }
  public static void main(String[] args) throws ${throws} { ${body} }
}`, { language: 'java', path: `${name}.java` });

// Answers with its owner's name, and closes the connection first, as most servers do.
const echo = (name) => `
try (ServerSocket server = new ServerSocket(5000)) {
  System.out.println("ready at " + InetAddress.getLocalHost().getHostAddress());
  while (true) try (Socket s = server.accept()) { writer(s).println("${name} got " + reader(s).readLine()); }
}`;
const ask = (host, text) => `
try (Socket s = new Socket()) {
  s.connect(new InetSocketAddress(${host}, 5000), 2000);
  writer(s).println("${text}"); System.out.println(reader(s).readLine());
} catch (IOException e) { System.out.println("no connection"); }`;
const addressOf = (run) => run.stdout.match(/ready at (\S+)/)[1];

test('a Java client finds the server of the same user', async () => {
    const client = await server.open();
    const running = java(client, 'Server', echo('Ann'));
    await running.printed('ready');
    for (const host of ['"localhost"', 'InetAddress.getLocalHost()', `"${addressOf(running)}"`]) {
        assert.equal((await java(client, 'Client', ask(host, 'hi')).finished()).stdout, 'Ann got hi\n', host);
    }
    // Other languages, too.
    const python = await client.run('import socket\ns = socket.create_connection(("localhost", 5000))\ns.sendall(b"py\\n")\nprint(s.recv(99))').finished();
    assert.equal(python.stdout, "b'Ann got py\\n'\n", python.stderr);
    client.close();
});

test('a chat in which both sides type', async () => {
    const client = await server.open();
    const side = (socket, first) => `
Scanner keys = new Scanner(System.in); ${socket}
for (int i = 0; i < 2; i++) { ${first} }`;
    const send = 'System.out.print("> "); writer(s).println(keys.nextLine());';
    const receive = 'System.out.println("< " + reader(s).readLine());';
    const host = java(client, 'Host', side('ServerSocket l = new ServerSocket(6000); System.out.println("ready"); Socket s = l.accept();', receive + send));
    await host.printed('ready');
    const guest = java(client, 'Guest', side('Socket s = new Socket("localhost", 6000);', send + receive));
    const shows = (run, count, text) => until(() => run.stdout.split(text).length > count, `${text} ${count} times, got ${JSON.stringify(run)}`);
    for (const round of [1, 2]) {
        await shows(guest, round, '> ');
        client.input(`question ${round}\n`, guest);
        await shows(host, round, '> ');
        client.input(`answer ${round}\n`, host); // not to the guest, though it was started last
        await guest.printed(`< answer ${round}`);
    }
    assert.equal((await host.finished()).stdout, 'ready\n< question 1\n> < question 2\n> ');
    assert.equal((await guest.finished()).stdout, '> < answer 1\n> < answer 2\n');
    client.close();
});

test('a server can be started again at once', async () => {
    // Without SO_REUSEADDR, so that it fails if the port is still in use in any way.
    const listen = 'import socket\ns = socket.socket()\ns.bind(("", 5000))\ns.listen()\nprint("ready", flush=True)\nwhile True: s.accept()[0].close()';
    // Several users, as ending a program only takes long enough to matter on a busy machine.
    await Promise.all(Array.from({ length: 10 }, async () => {
        const client = await server.open();
        let running = client.run(listen);
        await running.printed('ready');
        for (let round = 0; round < 5; round++) {
            await client.run('import socket\nprint(socket.create_connection(("localhost", 5000)).recv(1))').finished();
            running.stop();
            running = client.run(listen); // the client does not wait for the end either
            await until(() => running.stdout || running.exit, 'the server');
            assert.equal(running.stdout, 'ready\n', `round ${round}: ${running.stderr}`);
        }
        const second = await client.run(listen).finished();
        assert.match(second.stderr, /Address already in use/); // as on any PC
        client.close();
    }));
});

test(`${USERS} users run a server on the same port at the same time`, async () => {
    const users = await Promise.all(Array.from({ length: USERS }, async (_, i) => ({ name: `user${i}`, client: await server.open() })));
    await Promise.all(users.map(async (user) => {
        user.server = java(user.client, 'Server', echo(user.name));
        await user.server.printed('ready');
        user.address = addressOf(user.server);
    }));
    assert.equal(new Set(users.map((user) => user.address)).size, users.length, 'an address was given out twice');
    await Promise.all(users.map(async ({ name, client }, i) => {
        const own = await java(client, 'Client', ask('"localhost"', 'mine')).finished();
        assert.equal(own.stdout, `${name} got mine\n`);
        const other = await java(client, 'Client', ask(`"${users[(i + 1) % users.length].address}"`, 'theirs')).finished();
        assert.equal(other.stdout, 'no connection\n');
    }));
    users.forEach(({ client }) => client.close());
    await until(() => server.left().length === 0, 'cleanup');
});

test('two databases at the same time', async () => {
    const client = await server.open();
    const runs = [1, 2].map((n) => client.run(`SELECT pg_sleep(1); SELECT ${n} + 40 AS sum;`, { language: 'sql', path: 'query.sql' }));
    for (const [i, run] of runs.entries()) assert.match((await run.finished()).stdout, new RegExp(`4${i + 1}`), run.stderr);
    client.close();
});

test('goes on after the address was lost, as when Docker restarts', async () => {
    const client = await server.open();
    await until(() => server.left().length === 0, 'cleanup');
    await client.run('print(1)').finished();
    docker('kill', ...docker('ps', '-q', '--filter', 'label=coderunner.server=rust-3061'));
    const runs = [];
    while (runs.length < 3 && runs.at(-1)?.stdout !== '2\n') runs.push(await client.run('print(2)').finished());
    assert.equal(runs.at(-1).stdout, '2\n', JSON.stringify(runs));
    assert.ok(runs.length <= 2, 'only the run that finds the dead container may fail');
    client.close();
});

test('leaves nothing behind', async () => {
    server.closeClients();
    await until(() => server.left().length === 0, 'cleanup');
});
