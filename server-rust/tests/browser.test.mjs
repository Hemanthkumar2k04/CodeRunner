// The client in a real browser that can reach nothing but the server, as on a lab PC
// without internet. Needs Google Chrome or Chromium; CHROME can say where it is.

import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { startServer, until } from './support.mjs';

const chrome = [process.env.CHROME, 'google-chrome', 'chromium', 'chromium-browser']
    .find((name) => name && spawnSync(name, ['--version']).status === 0);

/** A tab, driven through Chrome's own debugging protocol. */
class Page {
    static async open(url) {
        const profile = mkdtempSync(join(tmpdir(), 'coderunner-chrome-'));
        const browser = spawn(chrome, [
            '--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--window-size=1400,900',
            '--no-first-run', '--disable-background-networking', '--disable-component-update', '--disable-sync',
            '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost', 'about:blank',
        ]);
        let log = '';
        browser.stderr.on('data', (data) => (log += data));
        after(async () => {
            const gone = new Promise((resolve) => browser.once('exit', resolve));
            browser.kill();
            await gone;
            rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 100 });
        });
        const [, port] = await until(() => log.match(/ws:\/\/127\.0\.0\.1:(\d+)/), 'Chrome');
        const target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === 'page');
        const socket = new WebSocket(target.webSocketDebuggerUrl);
        await new Promise((resolve) => socket.addEventListener('open', resolve));
        const page = new Page(socket);
        for (const domain of ['Page', 'Runtime', 'Network', 'Log']) await page.send(`${domain}.enable`);
        await page.send('Page.navigate', { url });
        return page;
    }

    constructor(socket) {
        Object.assign(this, { socket, waiting: new Map(), requests: [], problems: [] });
        const events = {
            'Network.requestWillBeSent': ({ request }) => this.requests.push(request.url),
            'Network.webSocketCreated': ({ url }) => this.requests.push(url),
            'Network.loadingFailed': ({ errorText, canceled }) => canceled || this.problems.push(errorText),
            'Runtime.exceptionThrown': ({ exceptionDetails: e }) => this.problems.push(e.exception?.description ?? e.text),
            'Log.entryAdded': ({ entry }) => entry.level === 'error' && this.problems.push(`${entry.text} ${entry.url ?? ''}`),
        };
        socket.addEventListener('message', ({ data }) => {
            const { id, method, params, result, error } = JSON.parse(data);
            if (id) this.waiting.get(id)(error ? Promise.reject(new Error(error.message)) : result);
            else events[method]?.(params);
        });
    }

    send(method, params = {}) {
        const id = this.waiting.size + 1;
        return new Promise((resolve) => {
            this.waiting.set(id, resolve);
            this.socket.send(JSON.stringify({ id, method, params }));
        });
    }

    async evaluate(expression) {
        const { result, exceptionDetails } = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
        assert.equal(exceptionDetails, undefined, expression);
        return result.value;
    }

    /** Wait until an expression is true, or until the page shows a text. */
    shows(what) {
        const text = () => this.evaluate('document.body.innerText.replaceAll("\\u00a0", " ")');
        const check = typeof what === 'string' ? async () => (await text()).includes(what) : () => this.evaluate(what.js);
        return until(check, JSON.stringify(what), 10_000).catch(async (error) => {
            throw new Error(`${error.message}\n${await text()}\n${this.problems.join('\n')}`);
        });
    }

    async click(selector) {
        const find = `document.querySelector(${JSON.stringify(selector)})`;
        await this.shows({ js: `!!${find}` });
        await this.evaluate(`${find}.scrollIntoView({ block: 'nearest' })`);
        const at = await this.evaluate(`(({ x, y, width, height }) => ({ x: x + width / 2, y: y + height / 2 }))(${find}.getBoundingClientRect())`);
        for (const type of ['mousePressed', 'mouseReleased']) {
            await this.send('Input.dispatchMouseEvent', { type, ...at, button: 'left', clickCount: 1 });
        }
    }

    /** Click on whatever has this text. */
    async choose(text, among = 'button, a, [role=menuitem], [role=treeitem], label') {
        await this.shows({ js: `!!(window.found = [...document.querySelectorAll(${JSON.stringify(among)})].find((e) => e.innerText.trim() === ${JSON.stringify(text)} && e.offsetParent))` });
        await this.evaluate('document.querySelectorAll("[data-chosen]").forEach((e) => e.removeAttribute("data-chosen")); window.found.setAttribute("data-chosen", "")');
        await this.click('[data-chosen]');
    }

    type(text) {
        return this.send('Input.insertText', { text });
    }

    async key(key, { ctrl = false, shift = false } = {}) {
        const code = { Enter: 13, a: 65, Backspace: 8 }[key];
        const common = { key, code: key.length === 1 ? `Key${key.toUpperCase()}` : key, windowsVirtualKeyCode: code, modifiers: ctrl * 2 + shift * 8 };
        const text = key === 'Enter' && !ctrl ? '\r' : undefined;
        await this.send('Input.dispatchKeyEvent', { type: text ? 'keyDown' : 'rawKeyDown', text, ...common });
        await this.send('Input.dispatchKeyEvent', { type: 'keyUp', ...common });
    }

    /** Create a file with the Explorer, and type into the editor. */
    async file(name, content = '') {
        await this.click('button:has(.lucide-file-plus)');
        await this.shows({ js: 'document.activeElement.placeholder === "filename.ext"' });
        await this.type(name);
        await this.key('Enter');
        await this.shows({ js: `![...document.querySelectorAll('[role=dialog]')].length` });
        if (!content) return;
        await this.shows({ js: 'document.querySelector(".monaco-editor .view-lines")?.innerText.trim() === ""' });
        await this.click('.monaco-editor .view-lines');
        await this.type(content);
    }
}

if (!chrome) test('the client in a browser', { skip: 'Chrome is not installed' }, () => {});
else {
    const server = await startServer({ PORT: 3065 });
    const page = await Page.open(server.url);
    // The console is cleared for each run. The shortcut does nothing until the last one is over.
    const ended = '[Process exited with code 0]';

    test('Ctrl+Enter runs the file that is open, as it is now', async () => {
        await page.file('one.py', 'print("first", 20 + 1)');
        await page.key('Enter', { ctrl: true });
        await page.shows('first 21');
        await page.shows(ended);
        await page.click('.monaco-editor .view-lines');
        await page.key('a', { ctrl: true });
        await page.type('print("changed", 20 + 2)');
        await page.key('Enter', { ctrl: true });
        await page.shows('changed 22');
        await page.shows(ended);
        await page.file('two.js', 'console.log("second", 20 + 3)');
        await page.key('Enter', { ctrl: true });
        await page.shows('second 23');
        // It must not add a line either.
        assert.equal(await page.evaluate('document.querySelectorAll(".view-line").length'), 1);
    });

    test('the editor knows the languages', async () => {
        // Each of these is checked by a different worker.
        await page.file('wrong.js', 'let = = 1');
        await page.shows({ js: '!!document.querySelector(".squiggly-error")' });
        await page.file('wrong.json', '{"a" 1}');
        await page.shows({ js: '!!document.querySelector(".squiggly-error")' });
        await page.file('wrong.css', 'a { color }');
        await page.shows({ js: '!!document.querySelector(".squiggly-error")' });
        await page.file('Main.java', 'public class Main { }');
        await page.shows({ js: 'new Set([...document.querySelectorAll(".view-line span span")].map((e) => e.className)).size > 1' });
        await page.file('page.html', '<p>');
    });

    test('every language runs', async () => {
        const programs = {
            'hello.py': ['print("python", 6 * 7)', 'python 42'],
            'hello.js': ['console.log("javascript", 6 * 7)', 'javascript 42'],
            'Hello.java': ['public class Hello { public static void main(String[] args) { System.out.println("java " + 6 * 7); } }', 'java 42'],
            'hello.c': ['#include <stdio.h>\nint main() { printf("c %d\\n", 6 * 7); }', 'c 42'],
            'hello.cpp': ['#include <iostream>\nint main() { std::cout << "c++ " << 6 * 7 << std::endl; }', 'c++ 42'],
            'hello.sql': ["SELECT 'sql ' || 6 * 7 AS answer;", 'sql 42'],
        };
        for (const [path, [code, output]] of Object.entries(programs)) {
            await page.file(path, code);
            await page.click('button:has(.lucide-play)');
            await page.shows(output);
            await page.shows({ js: '!document.querySelector("button .lucide-square")' });
        }
    });

    /** What the console shows, without empty lines. */
    const lines = () => page.evaluate('document.querySelector("main [role=tabpanel] > div").innerText.split("\\n").filter(Boolean)');
    const input = '[aria-label="Input for the program"]';

    test('the console shows what was typed for a program', async () => {
        await page.file('ask.py', 'name = input("Student: ")\nprint("Hello", name)\nnumbers = [input() for _ in range(3)]\nprint(numbers, input("Age: "))\nraise SystemExit(3)');
        await page.key('Enter', { ctrl: true });
        await page.shows({ js: `document.querySelector('${input}')?.parentElement.parentElement.innerText.includes('Student: ')` });
        await page.click('main [role=tabpanel] > div');
        // Not with a key for each letter, as with a phone or an input method.
        for (const letter of 'Ananya') await page.type(letter);
        await page.key('Enter');
        await page.shows('Hello Ananya');
        await page.type('1\n2\n');
        await page.key('Enter');
        await page.shows({ js: `document.querySelector('${input}')?.parentElement.parentElement.innerText.includes('Age: ')` });
        await page.type('20');
        await page.key('Enter');
        await page.shows('[Process exited with code 3]');
        const expected = ['Student: Ananya', 'Hello Ananya', '1', '2', "Age: 20", "['1', '2', ''] 20", '[Process exited with code 3]'];
        assert.deepEqual((await lines()).slice(-expected.length), expected);
        // How long it took says more about the user.
        assert.equal(await page.evaluate('document.querySelector("main [role=tab][data-state=active]").innerText.trim()'), 'ask.py');

        await page.choose('hello.c', 'span');
        await page.shows({ js: 'document.querySelector(".view-lines")?.innerText.includes("printf")' });
        await page.click('.monaco-editor .view-lines');
        await page.key('a', { ctrl: true });
        await page.type('#include <stdio.h>\nint main() { int n; printf("n? "); scanf("%d", &n); printf("%d\\n", n * 2); }');
        await page.key('Enter', { ctrl: true });
        await page.shows('[Running C code...]');
        await page.shows({ js: `document.querySelector('${input}')?.parentElement.parentElement.innerText.includes('n? ')` });
        await page.click('main [role=tabpanel] > div');
        await page.type('21\n');
        await page.shows(ended);
        assert.deepEqual((await lines()).slice(-3), ['n? 21', '42', ended]);
    });

    test('a small console is not cut off', async () => {
        await page.click('main button:has(.lucide-chevron-down)');
        const cutOff = () => page.evaluate(`[...document.querySelectorAll('main button:has(.lucide-chevron-up)')].map((button) => {
            const bar = button.closest('.cursor-pointer').getBoundingClientRect();
            return [bar.height > 30, Math.max(0, bar.bottom - innerHeight)];
        })`);
        for (const [width, height] of [[1280, 720], [1400, 757]]) {
            await page.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: 1, mobile: false });
            await until(async () => JSON.stringify(await cutOff()) === '[[true,0]]', 'the bar');
        }
        await page.send('Emulation.clearDeviceMetricsOverride');
        await page.click('main button:has(.lucide-chevron-up)');
    });

    test('notebooks work', async () => {
        // Something else is chosen before.
        await page.choose('ask.py', 'span');
        await page.file('book.ipynb');
        assert.deepEqual(await page.evaluate(`[...document.querySelectorAll('.bg-sidebar-accent')].map((e) => e.innerText.trim())`), ['book.ipynb']);
        await page.shows({ js: `[...document.querySelectorAll('main [data-slot=badge]')].some((e) => e.innerText === 'Notebook')` });
        await page.shows('Kernel Ready');
        await page.click('.monaco-editor .view-lines');
        await page.type('x = 41');
        await page.key('Enter', { shift: true });
        await page.shows({ js: 'document.querySelectorAll(".monaco-editor").length === 2' });
        await page.shows('[1]');
        // The next cell. Its editor is new, so it may not take the first click.
        await page.evaluate('document.querySelectorAll(".monaco-editor")[1].id = "second"');
        await until(async () => {
            await page.click('#second .view-lines');
            return page.evaluate('document.querySelector("#second").contains(document.activeElement)');
        }, 'the second cell');
        await page.type('print("sum", x + 1)');
        await page.key('Enter', { shift: true });
        await page.shows('sum 42');
    });

    test('cells of a notebook wait for each other, and for Python', async () => {
        await page.file('queue.ipynb');
        await page.shows('Kernel Ready');
        const cells = [
            'import time; time.sleep(2); print("first", 1)',
            'print("second", 2)',
            'import os; os._exit(3)',
            'print("after", 4)',
        ];
        /** Write a cell and run it, which leads to the next one. */
        const run = async (i) => {
            await page.shows({ js: `document.querySelectorAll('.monaco-editor').length === ${i + 1}` });
            await page.evaluate(`document.querySelectorAll('.monaco-editor')[${i}].id = 'cell${i}'`);
            await until(async () => {
                await page.click(`#cell${i} .view-lines`);
                return page.evaluate(`document.querySelector('#cell${i}').contains(document.activeElement)`);
            }, `cell ${i}`);
            await page.type(cells[i]);
            await page.key('Enter', { shift: true });
        };
        await run(0);
        await page.shows({ js: `!!document.querySelector('[aria-label=Runs]')` });
        await run(1);
        await page.shows({ js: `!!document.querySelector('[aria-label=Runs]') && !!document.querySelector('[aria-label=Waits]')` });
        await page.shows('second 2');
        assert.ok(await page.evaluate('document.body.innerText.includes("first 1")'));
        // Python ends, and the next cell starts it again.
        await run(2);
        await page.shows('The kernel stopped with exit code 3. Its variables are gone.');
        await run(3);
        await page.shows('after 4');
        await page.shows('Kernel Ready');
        // All of them, one after the other. The first one is slow.
        await page.choose('Run All');
        await page.shows({ js: `document.querySelectorAll('[aria-label=Waits]').length === 3` });
        await page.shows('The kernel stopped with exit code 3.');
        await page.shows('This cell was not run.');
    });

    test('shows whether programs have internet', async () => {
        await page.shows('Internet: off');
        await server.internet('on');
        await page.shows('Internet: on');
        await server.internet('off');
        await page.shows('Internet: off');
    });

    test('needed nothing from elsewhere', () => {
        const others = page.requests.filter((url) => !/^(http|ws):\/\/localhost:3065\/|^(data|blob|about):/.test(url));
        assert.deepEqual(others, []);
        // Monaco says "Canceled" if a file is closed while it is being checked.
        assert.deepEqual(page.problems.filter((problem) => !problem.startsWith('Canceled: Canceled')), []);
        assert.ok(page.requests.some((url) => url.includes('/assets/ts.worker')), page.requests.join('\n'));
    });
}
