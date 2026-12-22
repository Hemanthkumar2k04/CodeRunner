// Runs the real server against real Docker, using the Socket.IO library of the React
// client. Each test file has a server of its own, on its own port.

import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createRequire } from 'node:module';
import { after } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const { io } = createRequire(new URL('../../client/package.json', import.meta.url))('socket.io-client');

const docker = (...args) => execFileSync('docker', args, { encoding: 'utf8' }).split('\n').filter(Boolean);

export async function until(condition, what, timeout = 20_000) {
    for (const end = Date.now() + timeout; Date.now() < end; await sleep(25)) {
        const value = await condition();
        if (value) return value;
    }
    throw new Error(`timed out waiting for ${what}`);
}

/** One browser tab. */
class Client {
    constructor(socket) {
        this.socket = socket;
    }

    /** Start a run. `files` are extra files as { path: content }. */
    run(content, { files = {}, language = 'python', path = 'main.py' } = {}) {
        const sessionId = `${Date.now()}-${Math.random()}`;
        const run = { sessionId, stdout: '', stderr: '', system: '', events: [], exit: null };
        this.socket.on('output', (event) => {
            if (event.sessionId !== sessionId) return;
            assert.equal(run.exit, null, 'output arrived after exit');
            run[event.type] += event.data;
            run.events.push({ at: Date.now(), ...event });
        });
        this.socket.on('exit', (event) => {
            if (event.sessionId === sessionId) run.exit = event;
        });
        this.socket.emit('run', { sessionId, language, files: request(language, path, content, files).files });
        run.printed = (text) => until(() => run.stdout.includes(text), `output ${JSON.stringify(text)}, got ${JSON.stringify(run)}`);
        run.finished = (timeout) => until(() => run.exit, 'exit', timeout).then(() => run);
        run.stop = () => this.socket.emit('stop', { sessionId });
        return run;
    }

    input(text) {
        this.socket.emit('input', text);
    }

    close() {
        this.socket.close();
    }
}

/** What the client sends to run `path`, with extra files as { path: content }. */
export function request(language, path, content, extra = {}) {
    const all = Object.entries({ [path]: content, ...extra });
    const files = all.map(([p, content]) => ({ name: p.split('/').at(-1), path: p, content, toBeExec: p === path }));
    return { language, files };
}

export async function startServer(env) {
    const url = `http://localhost:${env.PORT}`;
    const binary = fileURLToPath(new URL(`../target/${process.env.PROFILE ?? 'debug'}/coderunner-server`, import.meta.url));
    const child = spawn(binary, { env: { ...process.env, ...env } });
    const clients = [];
    let log = '';
    child.stdout.on('data', (data) => (log += data));
    child.stderr.on('data', (data) => (log += data));

    const label = `label=coderunner.server=rust-${env.PORT}`;
    const server = {
        docker,
        url,
        containers: () => docker('ps', '-aq', '--filter', label),
        networks: () => docker('network', 'ls', '-q', '--filter', label),
        log: () => log,

        async open(options = {}) {
            const socket = io(url, { transports: ['websocket'], forceNew: true, reconnection: false, ...options });
            await new Promise((resolve, reject) => socket.on('connect', resolve).on('connect_error', reject));
            const client = new Client(socket);
            clients.push(client);
            return client;
        },

        /** POST /api/run */
        async post(body, options = {}) {
            const headers = { 'Content-Type': 'application/json' };
            const response = await fetch(`${url}/api/run`, { method: 'POST', headers, body: JSON.stringify(body), ...options });
            return { status: response.status, ...(await response.json()) };
        },

        closeClients: () => clients.forEach((client) => client.close()),

        async stop() {
            child.kill('SIGTERM');
            await until(() => child.exitCode !== null, 'the server to exit');
            return child.exitCode;
        },
    };
    after(async () => {
        server.closeClients();
        if (child.exitCode === null) await server.stop();
    });
    await until(() => {
        assert.equal(child.exitCode, null, `the server did not start:\n${log}`);
        return fetch(`${url}/api/health`).then((response) => response.ok, () => false);
    }, 'the server');
    return server;
}
