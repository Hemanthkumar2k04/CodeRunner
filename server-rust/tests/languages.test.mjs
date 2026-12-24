import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { request, startServer, until } from './support.mjs';

const server = await startServer({ PORT: 3056, RATE_LIMIT_SOCKET_RUN: 100, RATE_LIMIT_API_RUN: 1000, RUN_TIME_LIMIT_SECONDS: 20 });
const client = await server.open();

/** Run a program in the browser, and expect it to print something and succeed. */
async function expectOutput(language, path, content, expected, files = {}) {
    const run = await client.run(content, { language, path, files }).finished();
    assert.equal(run.exit.code, 0, JSON.stringify(run));
    assert.equal(run.stdout, expected);
}

test('JavaScript', async () => {
    await expectOutput('javascript', 'main.js', 'const { x } = require("./lib/x"); console.log(x)', '42\n', { 'lib/x.js': 'exports.x = 42' });
    const failed = await client.run('null.x', { language: 'javascript', path: 'main.js' }).finished();
    assert.match(failed.stderr, /TypeError/);
    assert.equal(failed.exit.code, 1);
});

test('C++ with a header, a second source file and data', async () => {
    const main = `#include "add.h"
#include <fstream>
#include <iostream>
int main() { std::string word; std::ifstream("data.txt") >> word; std::cout << word << add(2, 3) << std::endl; }`;
    const files = {
        'add.h': 'int add(int, int);',
        'add.cpp': '#include "add.h"\nint add(int a, int b) { return a + b; }',
        'data.txt': 'sum=',
        'other/main.cpp': 'int main() { return 9; }',
        'old.c': 'this is not C',
    };
    await expectOutput('cpp', 'main.cpp', main, 'sum=5\n', files);
    await expectOutput('cpp', 'lab/main.cpp', '#include <iostream>\nint main() { std::cout << "lab"; }', 'lab', files);
});

test('C with typed input, and what the compiler says', async () => {
    const run = client.run('#include <stdio.h>\nint main(void) { int n; printf("n? "); scanf("%d", &n); printf("%d\\n", n * 2); return n; }', { language: 'cpp', path: 'main.c' });
    await run.printed('n? ');
    client.input('21\n');
    await run.finished();
    assert.equal(run.stdout, 'n? 42\n');
    assert.equal(run.exit.code, 21);

    const broken = await client.run('int main(void) { return x; }', { language: 'cpp', path: 'main.c' }).finished();
    assert.match(broken.stderr, /main\.c:1:\d+: error: .x. undeclared/);
    assert.equal(broken.exit.code, 1);
});

test('every language can ask for input', async () => {
    const programs = [
        ['cpp', 'main.cpp', '#include <cstdio>\nint main() { char s[9]; printf("Name: "); scanf("%8s", s); printf("Hi %s\\n", s); }'],
        ['javascript', 'main.js', 'const rl = require("readline").createInterface(process.stdin); process.stdout.write("Name: "); rl.once("line", (l) => { console.log("Hi " + l); rl.close(); })'],
        ['javascript', 'main.js', 'const rl = require("readline").createInterface({ input: process.stdin }); process.stdout.write("Name: "); rl.on("line", (l) => { console.log("Hi " + l); rl.close(); })'],
        ['javascript', 'main.js', 'process.stdout.write("Name: "); process.stdin.once("data", (d) => { process.stdin.pause(); setTimeout(() => { process.stdout.write("Hi "); process.stdout.write(d); }, 100); })'],
        ['javascript', 'main.js', 'const rl = require("readline/promises").createInterface(process.stdin); (async () => { process.stdout.write("Name: "); console.log("Hi " + await rl.question("")); rl.close(); })()'],
        ['java', 'Main.java', 'public class Main { public static void main(String[] a) { System.out.print("Name: "); System.out.println("Hi " + new java.util.Scanner(System.in).nextLine()); } }'],
        ['cpp', 'main.cpp', '#include <iostream>\nint main() { std::string s; std::cout << "Name: "; std::cin >> s; std::cout << "Hi " << s << std::endl; }'],
        ['sql', 'main.sql', "\\prompt 'Name: ' name\n\\echo Hi :name"],
    ];
    for (const [language, path, content] of programs) {
        const run = client.run(content, { language, path });
        await run.printed('Name: ');
        await sleep(300); // it waits
        assert.equal(run.exit, null);
        client.input('Ada\n');
        await run.finished();
        assert.deepEqual([run.stdout, run.exit.code], ['Name: Hi Ada\n', 0], `${language}: ${run.stderr}`);
    }
});

test('JavaScript that asks twice, and that reads everything at once', async () => {
    const run = client.run('const rl = require("readline").createInterface(process.stdin, process.stdout); rl.question("A: ", (a) => { rl.pause(); setTimeout(() => rl.question("B: ", (b) => { console.log(a + b); rl.close(); }), 300); })', { language: 'javascript', path: 'main.js' });
    for (const letter of ['A', 'B']) {
        await run.printed(`${letter}: `);
        client.input(`${letter.toLowerCase()}\n`);
    }
    await run.finished();
    assert.deepEqual([run.stdout, run.exit.code], ['A: B: ab\n', 0], run.stderr);

    const { stdout, stderr } = await server.post(request('javascript', 'main.js', 'console.log(JSON.stringify(require("fs").readFileSync(0, "utf8")), process.argv.length)'));
    assert.equal(stdout, '"" 2\n', stderr);
});

test('Java with packages, folders and accents', async () => {
    const files = {
        'model/Student.java': 'package model;\npublic record Student(String name) {}',
        'Helper.java': 'class Helper { static String greet(model.Student s) { return "Olé " + s.name(); } }',
    };
    await expectOutput('java', 'Main.java', 'public class Main { public static void main(String[] a) { System.out.println(Helper.greet(new model.Student("Ana"))); } }', 'Olé Ana\n', files);
    // Two programs of the same name, one of them broken.
    const lab = 'public class Main { public static void main(String[] a) { System.out.println("lab2"); } }';
    await expectOutput('java', 'lab2/Main.java', lab, 'lab2\n', { 'lab1/Main.java': 'class Main { oops' });
    await expectOutput('java', 'app/Main.java', `package app;\nimport model.Student;\n${lab.replace('"lab2"', 'new Student("x").name()')}`, 'x\n', files);
});

// They cannot run anywhere: a class that does not match its file, and MySQL syntax.
const BROKEN_SAMPLES = ['03_simple_arrays.java', '04_moderate_streams.java', '05_complex_joins.sql'];

test('SQL keeps its tables between runs, but not between users', async () => {
    const sql = (content, user = client) => user.run(content, { language: 'sql', path: 'main.sql' }).finished();
    assert.equal((await sql('CREATE TABLE t (a int); INSERT INTO t VALUES (7);')).stdout, 'CREATE TABLE\nINSERT 0 1\n');
    assert.match((await sql('SELECT a FROM t;')).stdout, /^ a \n-+\n 7\n\(1 row\)/);
    const other = await server.open();
    assert.match((await sql('SELECT a FROM t;', other)).stderr, /relation "t" does not exist/);
    other.close();

    // A reset right after a change must not lose it.
    for (let i = 1; i <= 8; i++) {
        await sql('INSERT INTO t VALUES (0);');
        assert.match((await sql('SELECT count(*) FROM t;')).stdout, new RegExp(` ${i + 1}\n`));
    }
});

test('Stop ends a query and leaves the tables alone', async () => {
    const run = client.run('CREATE TABLE kept (a int);\n\\echo sleeping\nSELECT pg_sleep(300);', { language: 'sql', path: 'main.sql' });
    await run.printed('sleeping');
    run.stop();
    await run.finished();
    assert.equal(run.exit.code, -1);
    const next = await client.run("SELECT count(*) FROM pg_stat_activity WHERE query LIKE '%pg_sleep(3%' AND pid <> pg_backend_pid();\nSELECT count(*) FROM kept;", { language: 'sql', path: 'main.sql' }).finished();
    assert.deepEqual(next.stdout.match(/\d+(?=\n\(1 row)/g), ['0', '0'], next.stderr);
});

test('SQL does not run as root', async () => {
    await expectOutput('sql', 'main.sql', '\\! id -un', 'postgres\n');
});

test('keeps one container per language', async () => {
    assert.equal(server.containers().length, 4); // JavaScript, C/C++, Java and SQL
});

test('runs every sample program over HTTP', async () => {
    const folder = new URL('programs/', import.meta.url);
    const programs = readdirSync(folder).flatMap((language) => readdirSync(new URL(`${language}/`, folder)).map((name) => ({ language, name })));
    assert.ok(programs.length > 25);
    const failed = [];
    const worker = async () => {
        for (let program; (program = programs.pop()); ) {
            if (BROKEN_SAMPLES.includes(program.name)) continue;
            const content = readFileSync(new URL(`${program.language}/${program.name}`, folder), 'utf8');
            const result = await server.post(request(program.language, program.name, content));
            if (result.exitCode !== 0 || !result.stdout || result.stderr) failed.push({ ...program, ...result });
        }
    };
    await Promise.all(Array.from({ length: 4 }, worker));
    assert.deepEqual(failed, []);
});

test('cleans up', async () => {
    client.close();
    await until(() => server.left().length === 0, 'cleanup');
    assert.equal(await server.stop(), 0);
    assert.doesNotMatch(server.log(), /panicked|ERROR|WARN/);
});
