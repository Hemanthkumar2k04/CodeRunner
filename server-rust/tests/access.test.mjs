// Who can connect, and what the server sends to browsers.

import assert from 'node:assert/strict';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { request as httpRequest } from 'node:http';
import { networkInterfaces } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { brotliDecompressSync, gunzipSync } from 'node:zlib';
import { clientDir, failure, request, startServer } from './support.mjs';

// This computer as others see it. A connection to this address also comes from it.
const outside = Object.values(networkInterfaces()).flat().find((a) => a.family === 'IPv4' && !a.internal)?.address;

const [closed, open] = await Promise.all([
    startServer({ PORT: 3062, ALLOWED_NETWORKS: '10.99.0.0/24' }),
    startServer({ PORT: 3063, ALLOWED_NETWORKS: `10.99.0.0/24, ${outside}` }),
]);

// `fetch` neither shows compressed data as it is, nor lets one set all headers.
const get = (url, headers = {}) => new Promise((resolve, reject) => {
    httpRequest(url, { headers }, async (response) => {
        const body = Buffer.concat(await response.toArray());
        resolve({ status: response.statusCode, headers: response.headers, body, text: body.toString() });
    }).on('error', reject).end();
});

test('refuses other addresses, whatever they ask for', { skip: !outside && 'no network' }, async () => {
    const base = `http://${outside}:3062`;
    for (const path of ['/', '/editor', '/theme.js', '/api/health', '/socket.io/?EIO=4&transport=polling']) {
        const { status, text } = await get(base + path);
        assert.equal(status, 403, path);
        assert.match(text, new RegExp(`only be used from the college network.*${outside}`, 's'));
    }
    for (const name of ['X-Forwarded-For', 'X-Real-IP', 'Forwarded', 'Host']) {
        const { status } = await get(`${base}/api/health`, { [name]: name === 'Forwarded' ? 'for=127.0.0.1' : '127.0.0.1' });
        assert.equal(status, 403, `${name} must not help`);
    }
    const run = JSON.stringify(request('python', 'main.py', 'print(1)'));
    const response = await fetch(`${base}/api/run`, { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: run });
    assert.equal(response.status, 403);
    await assert.rejects(closed.open({ url: base }), 'a WebSocket');
    assert.ok(closed.log().includes(`refused ${outside}`), closed.log());
});

test('this computer always has access', async () => {
    assert.equal((await get('http://127.0.0.1:3062/')).status, 200);
    const client = await closed.open();
    assert.equal((await client.run('print(1)').finished()).stdout, '1\n');
    client.close();
});

test('lets allowed addresses in', { skip: !outside && 'no network' }, async () => {
    const base = `http://${outside}:3063`;
    assert.equal((await get(base)).status, 200);
    const client = await open.open({ url: base });
    assert.equal((await client.run('print(2)').finished()).stdout, '2\n');
    client.close();
});

test('other websites cannot use it through the browser of a student', async () => {
    const { url } = open;
    const paths = ['/api/health', '/socket.io/?EIO=4&transport=polling'];
    for (const path of paths) {
        for (const Origin of ['https://example.com', 'http://localhost:9999', 'null']) {
            assert.equal((await get(url + path, { Origin })).status, 403, `${Origin} ${path}`);
        }
        assert.equal((await get(url + path, { Origin: url })).status, 200);
    }
    await assert.rejects(open.open({ extraHeaders: { Origin: 'https://example.com' } }), 'a WebSocket');
    // While Vite serves the client, it passes on what the browser sent.
    const viaVite = { Origin: 'http://localhost:5173', Host: 'localhost:5173' };
    assert.equal((await get(`${url}/api/health`, viaVite)).status, 200);
});

test('serves the client', async () => {
    const page = readFileSync(join(clientDir, 'index.html'), 'utf8');
    for (const path of ['/', '/editor', '/some/page']) {
        const { status, text, headers } = await get(open.url + path);
        assert.deepEqual([status, text], [200, page], path);
        assert.equal(headers['cache-control'], 'no-cache');
        assert.match(headers['content-security-policy'], /^default-src 'self';/);
        assert.equal((await get(open.url + path, { 'If-Modified-Since': headers['last-modified'] })).status, 304);
    }

    const files = readdirSync(clientDir, { recursive: true })
        .filter((file) => statSync(join(clientDir, file)).isFile() && !/\.(br|gz)$/.test(file));
    assert.ok(files.length > 50);
    const unpack = { gzip: gunzipSync, br: brotliDecompressSync };
    let compressed = 0;
    for (const file of files) {
        const original = readFileSync(join(clientDir, file));
        const { status, body, headers } = await get(`${open.url}/${file}`, { 'Accept-Encoding': 'gzip, deflate' });
        assert.equal(status, 200, file);
        const encoding = headers['content-encoding'];
        compressed += Boolean(encoding);
        assert.ok(original.equals(encoding ? unpack[encoding](body) : body), file);
        assert.ok(original.length < 100_000 || !/\.(js|css)$/.test(file) || encoding, `${file} should be compressed`);
        const hashed = /^(assets\/|coderunner-)/.test(file);
        assert.match(headers['cache-control'], hashed ? /immutable/ : /no-cache/, file);
    }
    assert.ok(compressed > 5);
    const script = files.find((file) => file.endsWith('.js'));
    assert.match((await get(`${open.url}/${script}`)).headers['content-type'], /javascript/);
});

test('says so if something is not there', async () => {
    for (const path of ['/coderunner-old.js', '/icons/none.svg', '/api/none', '/%00.js', '/../Cargo.toml', '/%2e%2e/package.json']) {
        const { status, headers } = await get(open.url + path);
        assert.equal(status, 404, path);
        assert.equal(headers['cache-control'], undefined, path);
    }
});

test('does not start if programs could not be kept off the network', () => {
    assert.match(failure({ PORT: 3069, NETWORK_RUNTIME_IMAGE: 'no-such-image' }), /no-such-image has not been built/);
    assert.match(failure({ PORT: 3069, NETWORK_RUNTIME_IMAGE: 'python-runtime' }), /the firewall for programs does not work/);
    assert.match(failure({ PORT: 3069, ALLOWED_NETWORKS: '10.99.0.0/2' }), /ALLOWED_NETWORKS has an invalid value/);
});
