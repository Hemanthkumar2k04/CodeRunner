import assert from 'node:assert/strict';
import { describe, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { startServer, until } from './support.mjs';

const IDLE_LIMIT = 4;
const TIME_LIMIT = 8;

const [server, small, broken] = await Promise.all([
    startServer({
        PORT: 3058,
        DOCKER_MEMORY_NOTEBOOK: '300m',
        RUN_IDLE_LIMIT_SECONDS: IDLE_LIMIT,
        RUN_TIME_LIMIT_SECONDS: TIME_LIMIT,
        RUN_OUTPUT_LIMIT_BYTES: 100_000,
    }),
    startServer({ PORT: 3059, MAX_CONCURRENT_SESSIONS: 1, NOTEBOOK_TTL: 3000 }),
    startServer({ PORT: 3060, PYTHON_RUNTIME_IMAGE: 'javascript-runtime' }),
]);
const { docker } = server;

/** Run a test with a browser tab of its own. */
const withClient = (name, run, on = server) => test(name, async () => {
    const client = await on.open();
    await run(client);
    client.close();
});

const isPng = (image) => Buffer.from(image, 'base64').subarray(1, 4).toString() === 'PNG';

describe('notebooks', { concurrency: 5 }, () => {
    withClient('keep variables and show the value of the last line', async (client) => {
        const notebook = await client.notebook();
        const first = await notebook.run('x = 5\nx + 1').finished();
        assert.deepEqual([first.stdout, first.count], ['6\n', 1]);
        await notebook.becomes('idle');
        assert.equal(await notebook.result('def double(n): return 2 * n'), '');
        assert.equal(await notebook.result('print(double(x))\nx + 1;'), '10\n', 'a semicolon hides the value');
        assert.equal(notebook.cells['cell-2'].count, 3);

        const names = notebook.events.filter((e) => e.cellId === 'cell-0' || e.event === 'status').slice(0, 5);
        assert.deepEqual(names.map((e) => e.status ?? e.event), ['busy', 'execution_started', 'output', 'cell_complete', 'idle']);
    });

    withClient('show output as it is, while the cell runs', async (client) => {
        const notebook = await client.notebook();
        const text = 'a\n\n  b\r\n日本 🦀';
        assert.equal(await notebook.result(`print(${JSON.stringify(text)}, end="")`), text);
        const slow = await notebook.run('import sys, time\nfor i in range(4):\n  print(i)\n  time.sleep(0.3)\nprint("oops", file=sys.stderr)').finished();
        assert.deepEqual([slow.stdout, slow.stderr], ['0\n1\n2\n3\n', 'oops\n']);
        const updates = notebook.events.filter((e) => e.cellId === slow.cellId && e.type === 'stdout');
        assert.ok(updates.at(-1).at - updates[0].at > 700);

        // Programs that a cell starts print to the same place, and in order.
        const mixed = await notebook.result('import subprocess\nfor i in range(100):\n  print("p", i)\n  subprocess.run(["echo", f"s {i}"])\n!echo shell');
        const expected = Array.from({ length: 100 }, (_, i) => `p ${i}\ns ${i}\n`).join('');
        assert.equal(mixed, expected + 'shell\n');
        assert.equal(await notebook.result('from multiprocessing import Pool\ndef f(n): print("child"); return n\nwith Pool(1) as p: r = p.map(f, [7])\nr'), 'child\n[7]\n');
    });

    withClient('show plots and tables', async (client) => {
        const notebook = await client.notebook();
        const plots = await notebook.run('%matplotlib inline\nimport matplotlib.pyplot as plt\nplt.plot([1, 2])\nplt.show()\nprint("between")\nplt.plot([2, 1]);').finished();
        assert.equal(plots.error + plots.stderr, '');
        assert.ok(plots.images.length === 2 && plots.images.every(isPng));
        const order = notebook.events.filter((e) => e.event === 'output').map((e) => e.type);
        assert.deepEqual(order, ['image', 'stdout', 'image']);

        const table = await notebook.run('import pandas as pd\ndf = pd.DataFrame({"a": [1, 2]})\ndf.head()').finished();
        assert.equal(table.stdout, '   a\n0  1\n1  2\n');
        const html = await notebook.run('from IPython.display import HTML, display\ndisplay(HTML("<script>alert(1)</script>"))').finished();
        assert.doesNotMatch(JSON.stringify(notebook.events), /<script>/);
        assert.match(html.stdout, /HTML object/);
    });

    withClient('explain errors and go on', async (client) => {
        const notebook = await client.notebook();
        const crash = await notebook.run('x = 1\ndef f(): return x / 0\nf()').finished();
        assert.match(crash.error, /line 3[^]*line 2, in f\(\)[^]*ZeroDivisionError: division by zero/);
        assert.doesNotMatch(crash.error, /\x1b/, 'no colour codes');
        assert.match((await notebook.run('x = = 1').finished()).error, /SyntaxError/);
        assert.match((await notebook.run('import sys; sys.exit(1)').finished()).error, /SystemExit/);
        const input = await notebook.run('name = input("Name: ")').finished();
        assert.match(input.error, /^input\(\) does not work in a notebook\. .*\n$/);
        assert.equal(await notebook.result('import sys\nsys.stdin.read()\nx'), '1\n');
    });

    withClient('run cells one after the other when all are sent at once', async (client) => {
        const notebook = await client.notebook();
        const cells = ['import time; time.sleep(1); x = 1', 'x += 1', '1 / 0', 'x += 1', 'x'].map((code) => notebook.run(code));
        await Promise.all(cells.map((cell) => cell.finished()));
        assert.deepEqual(cells.map((cell) => cell.count), [1, 2, 3, 4, 5]);
        assert.equal(cells[4].stdout, '3\n');
        await notebook.becomes('idle');
        assert.equal(notebook.names('status').filter((e) => e.status === 'idle').length, 1, 'idle only at the end');
    });

    withClient('interrupt a cell without losing variables', async (client) => {
        const notebook = await client.notebook();
        await notebook.result('x = 42');
        for (const code of ['while True: pass', 'import time\ntime.sleep(60)', 'import subprocess\nsubprocess.run(["sleep", "60"])', '!sleep 60']) {
            const seen = notebook.events.length;
            const cell = notebook.run(`print("go")\n${code}`);
            const waiting = [notebook.run('x = 0'), notebook.run('x = 0')];
            await cell.printed('go');
            await sleep(200);
            const start = Date.now();
            notebook.send('interrupt');
            await cell.finished();
            assert.ok(Date.now() - start < 2000);
            assert.match(cell.error + cell.stderr, /KeyboardInterrupt/, code);
            await notebook.happens('interrupted', seen);
            for (const other of waiting) assert.match((await other.finished()).error, /was not run/);
            await notebook.becomes('idle');
        }
        assert.equal(await notebook.result('x'), '42\n');
        notebook.send('interrupt'); // nothing to interrupt, and nothing breaks
        await sleep(200);
        assert.equal(await notebook.result('import time; time.sleep(0.3)\nx'), '42\n');
    });

    withClient('restart, even if a cell ignores the interrupt', async (client) => {
        const notebook = await client.notebook();
        await notebook.result('x = 1\nopen("data.txt", "w").write("kept");\nimport subprocess\nsubprocess.Popen(["sleep", "1000"], start_new_session=True)\nNone');
        const stubborn = notebook.run('import time\nprint("go")\nwhile True:\n  try: time.sleep(1); print(".")\n  except: pass');
        notebook.run('never = 1');
        await stubborn.printed('go');
        notebook.send('interrupt');
        await until(() => stubborn.error, 'a hint');
        assert.match(stubborn.error, /You can restart the kernel/);
        notebook.send('restart');
        await notebook.happens('restarted');
        assert.ok(stubborn.done);
        await notebook.becomes('idle');
        const id = notebook.kernelId;
        assert.match((await notebook.run('x').finished()).error, /NameError/);
        assert.equal(notebook.kernelId, id);
        assert.equal(notebook.cells['cell-3'].count, 1);
        assert.match((await notebook.run('never').finished()).error, /NameError/);
        assert.equal(await notebook.result('print(open("data.txt").read())'), 'kept\n');
        const count = 'import glob\nall = [open(p).read().split("\\0") for p in glob.glob("/proc/[0-9]*/cmdline")]\nsum(c[0] == "python" for c in all), sum("1000" in c for c in all)';
        assert.equal(await notebook.result(count), '(1, 0)\n', 'only the new kernel is running');
    });

    withClient('survive a kernel that runs out of memory or exits', async (client) => {
        const notebook = await client.notebook();
        const hungry = notebook.run('x = bytearray(10**9)');
        const next = notebook.run('1');
        await Promise.all([hungry.finished(), next.finished()]);
        await notebook.becomes('dead');
        assert.match(notebook.errors[0], /used too much memory\. Its variables are gone/);
        assert.match(next.error, /was not run/);

        notebook.send('restart');
        await notebook.happens('restarted');
        assert.equal(await notebook.result('1 + 1'), '2\n');

        notebook.run('import os; os._exit(3)');
        await notebook.becomes('dead');
        assert.match(notebook.errors[1], /exit code 3/);
        await notebook.open(); // what the client does when a cell is run
        assert.equal(await notebook.result('1 + 2'), '3\n');

        notebook.run('import os; os._exit(3)');
        await until(() => notebook.errors.length === 3, 'the third exit');
        const cells = ['y = 1', 'y'].map((code) => notebook.run(code)); // "Run all"
        await Promise.all(cells.map((cell) => cell.finished()));
        assert.equal(cells[1].stdout, '1\n');
    });

    withClient('stop cells that take too long, but keep the variables', async (client) => {
        const [silent, busy, stubborn] = await Promise.all(['a', 'b', 'c'].map((id) => client.notebook(id)));
        await Promise.all([silent, busy, stubborn].map((notebook) => notebook.result('x = 1')));
        const start = Date.now();
        const timed = async (notebook, code) => {
            const cell = await notebook.run(code).finished();
            return [cell, (Date.now() - start) / 1000];
        };
        const [[a, aTime], [b, bTime], [c, cTime]] = await Promise.all([
            timed(silent, 'while True: pass'),
            timed(busy, 'import time\nwhile True: print("."); time.sleep(0.5)'),
            timed(stubborn, 'while True:\n  try:\n    while True: sum(range(1000))\n  except: pass'),
        ]);
        assert.match(a.error, /^Stopped: nothing was printed for 4 seconds\.\n$/);
        assert.match(b.error, /^Stopped: it ran for more than 8 seconds\.\n$/);
        assert.match(c.error, /did not react, so the kernel was restarted/);
        assert.ok(aTime >= 4 && aTime < 6 && bTime >= 8 && bTime < 10 && cTime >= 7 && cTime < 9.5, `${[aTime, bTime, cTime]}`);
        assert.deepEqual(await Promise.all([silent, busy].map((notebook) => notebook.result('x'))), ['1\n', '1\n']);
        await stubborn.happens('restarted');
        assert.match((await stubborn.run('x').finished()).error, /NameError/);
    });

    withClient('stop cells that print too much', async (client) => {
        const notebook = await client.notebook();
        const cell = await notebook.run('x = 1\nwhile True: print("y" * 1000)').finished();
        assert.match(cell.error, /^Stopped: it printed more than 100000 bytes\.\n$/);
        assert.ok(cell.stdout.length <= 100_000 && cell.stdout.length > 50_000);
        assert.equal(await notebook.result('x'), '1\n');
        // Plots are larger than the limit for text allows.
        const plots = await notebook.run('import numpy as np, matplotlib.pyplot as plt\nfor _ in range(3): plt.imshow(np.random.rand(300, 300)); plt.show()').finished();
        assert.ok(plots.images.length === 3 && plots.images.join('').length > 100_000, plots.error);
    });

    withClient('are not confused by cells that imitate the kernel', async (client) => {
        const notebook = await client.notebook();
        const fake = (json) => `import os; os.write(1, b'\\x1b_coderunner:${json}\\x1b\\\\');`;
        for (const json of ['{"done": null}', '{"ready": 1}', '{"image_end": null}', '{"error": 5}', 'x', '[]']) await notebook.run(fake(json)).finished();
        await sleep(300);
        assert.equal(await notebook.result('"fine"'), "'fine'\n");
        const huge = await notebook.run('import os\nwhile True: os.write(1, b\'\\x1b_coderunner:{"image_part": "\' + b"x" * 4000 + b\'"}\\x1b\\\\\')').finished();
        await notebook.becomes('dead');
        assert.ok(huge.done);
        assert.match(notebook.errors[0], /too large/);
        await notebook.open();
        assert.equal(await notebook.result('1'), '1\n');
    });

    test('belong to one connection only', async () => {
        const [owner, other] = [await server.open(), await server.open()];
        const notebook = await owner.notebook();
        await notebook.result('secret = 1');
        // The same happens to the owner after losing the connection.
        const stranger = await other.notebook();
        assert.notEqual(stranger.kernelId, notebook.kernelId);
        stranger.kernelId = notebook.kernelId;
        const cell = await stranger.run('secret').finished();
        assert.match(cell.error, /kernel of this notebook is gone/);
        assert.equal(stranger.status, 'dead');
        for (const event of ['interrupt', 'restart', 'shutdown']) stranger.send(event);
        await until(() => stranger.errors.length === 3, 'three errors');
        assert.equal(await notebook.result('secret'), '1\n');
        await stranger.open(); // what the client does next
        assert.equal(await stranger.result('2'), '2\n');
        owner.close();
        other.close();
    });

    withClient('keep their kernel when closed and opened again', async (client) => {
        const first = await client.notebook('first');
        const { kernelId } = first;
        const slow = first.run('import time\nx = 1\nfor i in range(10): print(i); time.sleep(0.2)');
        await slow.printed('1');
        client.socket.off(); // the editor is gone, and so is all it knew
        const again = await client.notebook('first');
        assert.equal(again.kernelId, kernelId);
        again.cells['cell-0'] = { ...slow, stdout: '', done: false };
        again.cells['cell-1'] = null;
        const cell = again.run('x');
        await again.becomes('busy');
        assert.equal((await cell.finished()).stdout, '1\n');
        assert.match(again.cells['cell-0'].stdout, /9\n$/);
        await again.becomes('idle');

        // Opening many of them closes the one that was not used for the longest time.
        const others = [];
        for (const id of ['b', 'c', 'd', 'e']) others.push(await client.notebook(id));
        await again.result('x');
        await client.notebook('f');
        await others[0].happens('shutdown_complete');
        assert.equal(await again.result('x'), '1\n');
        // At the same moment, without being told to wait for each other.
        for (let round = 0; round < 15; round++) await Promise.all(others.slice(1).map((notebook) => notebook.result('1')));
    });

    test('have limits, a network of their own, and leave nothing behind', async () => {
        const client = await server.open();
        const before = new Set(server.containers());
        const notebook = await client.notebook();
        assert.equal(await notebook.result('import os\nos.getuid() != 0, os.getcwd(), os.access(".", os.W_OK)'), "(True, '/app', True)\n");
        const id = notebook.kernelId.split('-').slice(1, -1).join('-');
        const network = `coderunner-rust-3058-${id}`;
        const [address] = docker('ps', '-q', '--no-trunc', '--filter', `network=${network}`);
        const [container] = server.containers().filter((id) => !before.has(id) && docker('inspect', id, '--format', '{{.HostConfig.NetworkMode}}')[0] === `container:${address}`);
        const [{ HostConfig: host }] = JSON.parse(docker('inspect', container).join('\n'));
        assert.deepEqual([host.Memory, host.MemorySwap, host.NanoCpus, host.PidsLimit], [300 << 20, 300 << 20, 1e9, 256]);
        assert.deepEqual(Object.keys(JSON.parse(docker('inspect', address, '--format', '{{json .NetworkSettings.Networks}}')[0])), [network]);

        // A program does not disturb the notebook.
        await notebook.result('x = 1');
        const run = await client.run('print("program")').finished();
        assert.equal(run.stdout, 'program\n');
        assert.equal(await notebook.result('x'), '1\n');

        // They are on the same PC, so to speak.
        const web = client.run('import http.server as h\nprint("up", flush=True)\nh.HTTPServer(("", 8000), h.SimpleHTTPRequestHandler).serve_forever()');
        await web.printed('up');
        assert.equal(await notebook.result('import urllib.request as u\nu.urlopen("http://localhost:8000").status'), '200\n');

        notebook.send('shutdown');
        await notebook.happens('shutdown_complete');
        assert.ok(!docker('ps', '-aq').includes(container));
        await notebook.open();
        notebook.run('while True: pass');
        await notebook.becomes('busy');
        client.close();
        await until(() => !docker('ps', '-aq').some((id) => address.startsWith(id)), 'the address to go');
        await until(() => docker('network', 'ls', '-q', '--filter', `name=${network}`).length === 0, 'the network to go');
    });

    withClient('wait for their turn, and stop when nobody uses them', async (client) => {
        const notebook = await client.notebook();
        const other = await small.open();
        const run = other.run('print("go")\ninput()');
        await run.printed('go');
        const [cell, dropped] = [notebook.run('x = 1'), notebook.run('2')];
        await until(() => cell.stderr, 'the note');
        assert.match(cell.stderr, /Waiting for other programs/);
        assert.equal(cell.count, null);
        notebook.send('interrupt'); // a cell that waits can be interrupted, too
        for (const each of [cell, dropped]) assert.match((await each.finished()).error, /was not run/);

        const again = notebook.run('"my turn"');
        await until(() => again.stderr, 'the note');
        other.input('\n');
        assert.equal((await again.finished()).stdout, "'my turn'\n");
        assert.equal(again.count, 1);
        other.close();

        await notebook.becomes('dead'); // after 3 seconds
        assert.match(notebook.errors[0], /after 3 seconds without use/);
        await notebook.open();
        assert.match((await notebook.run('x').finished()).error, /NameError/);
    }, small);

    withClient('say so when they cannot start', async (client) => {
        const events = [];
        client.socket.onAny((event, data) => event !== 'internet' && events.push({ event, ...data }));
        const answers = (count) => until(() => events.length >= count && events, `${count} events, got ${JSON.stringify(events)}`);
        client.socket.emit('kernel:start', { notebookId: 'n', language: 'python' });
        await answers(2);
        assert.deepEqual([events[0].event, events[0].notebookId], ['kernel:error', 'n']);
        assert.match(events[0].error, /could not start/);
        // The client does not know the kernel yet, and gets out of "starting" this way.
        assert.deepEqual(events[1], { event: 'kernel:status', kernelId: null, status: 'dead' });
        client.socket.emit('kernel:start', { notebookId: 'n', language: 'ruby' });
        await answers(4);
        assert.match(events[2].error, /only run Python/);
        for (const nonsense of [undefined, null, 5, {}, { kernelId: 1 }]) for (const event of ['start', 'execute', 'interrupt', 'restart', 'shutdown']) client.socket.emit(`kernel:${event}`, nonsense);
        await sleep(200);
        assert.equal(events.length, 4);
        assert.equal(broken.containers().length, 0);
    }, broken);
});
