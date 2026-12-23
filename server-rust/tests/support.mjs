// Runs the real server against real Docker, using the Socket.IO library of the React
// client. Each test file has a server of its own, on its own port.

import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn, spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { after } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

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
        this.latest = run;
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

    /** Type something for a program, the latest one by default. */
    input(text, { sessionId } = this.latest) {
        this.socket.emit('input', text, sessionId);
    }

    /** Open a notebook and wait for its kernel. */
    async notebook(id = 'notebook.ipynb') {
        const notebook = new Notebook(this.socket, id);
        await notebook.open();
        return notebook;
    }

    close() {
        this.socket.close();
    }
}

/** An open notebook. Like the client, it ignores what is about other kernels. */
class Notebook {
    constructor(socket, id) {
        Object.assign(this, { socket, id, kernelId: null, status: 'disconnected', errors: [], events: [], cells: {} });
        const on = (event, handle) => socket.on(`kernel:${event}`, (data) => {
            if (data.notebookId !== undefined ? data.notebookId !== id : data.kernelId !== this.kernelId) return;
            this.events.push({ event, at: Date.now(), ...data });
            handle?.(data, this.cells[data.cellId]);
        });
        on('started', ({ kernelId }) => Object.assign(this, { kernelId, status: 'idle' }));
        on('status', ({ status }) => (this.status = status));
        on('error', ({ error }) => this.errors.push(error));
        on('execution_started', ({ executionCount }, cell) => (cell.count = executionCount));
        on('output', ({ type, content }, cell) => (type === 'image' ? cell.images.push(content) : (cell[type] += content)));
        on('cell_complete', (_, cell) => {
            assert.equal(cell.done, false, 'a cell was completed twice');
            cell.done = true;
        });
        on('interrupted');
        on('restarted', () => (this.status = 'idle'));
        on('shutdown_complete', () => Object.assign(this, { kernelId: null, status: 'disconnected' }));
    }

    async open() {
        const before = this.names('started').length;
        this.socket.emit('kernel:start', { notebookId: this.id, language: 'python' });
        await until(() => this.names('started').length > before, `the kernel, got ${JSON.stringify(this.errors)}`);
    }

    /** Send a cell without waiting for the kernel to be idle, as "Run all" does. */
    run(code) {
        const cellId = `cell-${Object.keys(this.cells).length}`;
        const cell = { cellId, stdout: '', stderr: '', error: '', images: [], count: null, done: false };
        this.cells[cellId] = cell;
        this.socket.emit('kernel:execute', { kernelId: this.kernelId, cellId, code });
        cell.printed = (text) => until(() => cell.stdout.includes(text), `output ${JSON.stringify(text)}, got ${JSON.stringify(cell)}`);
        cell.finished = () => until(() => cell.done, `the cell to finish, got ${JSON.stringify(cell).slice(0, 2000)}`).then(() => cell);
        return cell;
    }

    /** Run a cell that should work, and return what it prints. */
    async result(code) {
        const { stdout, stderr, error } = await this.run(code).finished();
        assert.equal(stderr + error, '');
        return stdout;
    }

    send(event) {
        this.socket.emit(`kernel:${event}`, { kernelId: this.kernelId });
    }

    /** Wait for an event after which `start` events have already been seen. */
    async happens(event, start = 0) {
        return until(() => this.events.slice(start).find((e) => e.event === event), `kernel:${event}, got ${JSON.stringify(this.events.slice(start)).slice(0, 2000)}`);
    }

    async becomes(status) {
        await until(() => this.status === status, `the kernel to be ${status}, but it is ${this.status}`);
    }

    names(event) {
        return this.events.filter((e) => e.event === event);
    }
}

/** What the client sends to run `path`, with extra files as { path: content }. */
export function request(language, path, content, extra = {}) {
    const all = Object.entries({ [path]: content, ...extra });
    const files = all.map(([p, content]) => ({ name: p.split('/').at(-1), path: p, content, toBeExec: p === path }));
    return { language, files };
}

const path = (relative) => fileURLToPath(new URL(relative, import.meta.url));
const binary = path(`../target/${process.env.PROFILE ?? 'debug'}/coderunner-server`);
export const clientDir = path('../../client/dist');

/** What the server says when it refuses to start. */
export function failure(env) {
    const { status, stderr } = spawnSync(binary, { env: { ...process.env, ...env }, encoding: 'utf8', timeout: 20_000 });
    assert.equal(status, 1, 'the server should not start');
    return stderr;
}

export async function startServer(env) {
    const url = `http://localhost:${env.PORT}`;
    env = { ...process.env, CLIENT_DIR: clientDir, ...env };
    const child = spawn(binary, { env });
    const clients = [];
    let log = '';
    child.stdout.on('data', (data) => (log += data));
    child.stderr.on('data', (data) => (log += data));

    const label = `label=coderunner.server=rust-${env.PORT}`;
    const server = {
        docker,
        url,
        /** The containers in which something runs. */
        containers: () => docker('ps', '-a', '--filter', label, '--format', '{{.ID}} {{.Label "coderunner.role"}}')
            .filter((line) => !line.endsWith(' address')).map((line) => line.split(' ')[0]),
        /** Everything that the server has created and not removed. */
        left: () => [...docker('ps', '-aq', '--filter', label), ...docker('network', 'ls', '-q', '--filter', label)],
        log: () => log,

        async open(options = {}) {
            const socket = io(options.url ?? url, { transports: ['websocket'], forceNew: true, reconnection: false, ...options });
            const client = new Client(socket);
            clients.push(client);
            socket.on('internet', ({ on }) => (client.internet = on));
            await new Promise((resolve, reject) => socket.on('connect', resolve).on('connect_error', reject));
            return client;
        },

        /** Use the command for the person in charge. */
        async internet(...state) {
            return (await promisify(execFile)(binary, ['internet', ...state], { env })).stdout.trim();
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
        return log.includes('listening on'); // asking the port could reach another server
    }, 'the server');
    return server;
}
