/**
 * Session isolation: a pool container must be attached to its own session
 * network and nothing else. The Docker SDK is replaced by an in-memory stand-in
 * that treats networks the way the daemon does, so pool.ts, dockerClient.ts and
 * networkManager.ts all run for real.
 */

interface FakeContainer {
    networks: Set<string>;
    running: boolean;
}

// Prefixed with "mock" so the jest.mock factories may use them.
const mockContainers = new Map<string, FakeContainer>();
const mockNetworks = new Set<string>(['bridge']);

jest.mock('child_process', () => ({
    execSync: () => 'unix:///var/run/docker.sock',
}));

// Plain functions rather than jest.fn(): the `resetMocks` option would strip them.
jest.mock('dockerode', () => {
    const { PassThrough } = require('stream');
    const requireNetwork = (name: string) => {
        if (!mockNetworks.has(name)) {
            throw Object.assign(new Error(`network ${name} not found`), { statusCode: 404 });
        }
    };

    return class FakeDocker {
        modem = { demuxStream: () => undefined };

        async createContainer(opts: any) {
            const id = `container-${mockContainers.size}`;
            // Like the daemon: without a NetworkMode, the container joins the default bridge.
            mockContainers.set(id, { networks: new Set([opts.HostConfig?.NetworkMode ?? 'bridge']), running: false });
            return { id };
        }

        getContainer(id: string) {
            const container = mockContainers.get(id)!;
            return {
                inspect: async () => ({ State: { Running: container.running } }),
                start: async () => {
                    container.networks.forEach(requireNetwork);
                    container.running = true;
                },
                // Every command succeeds at once, including the Postgres readiness check.
                exec: async () => ({
                    start: (_opts: unknown, callback: (err: null, stream: unknown) => void) => {
                        const stream = new PassThrough();
                        callback(null, stream);
                        stream.resume();
                        stream.end();
                    },
                    inspect: async () => ({ ExitCode: 0 }),
                }),
            };
        }

        async listNetworks({ filters }: { filters: { name: string[] } }) {
            return [...mockNetworks].filter((name) => name.includes(filters.name[0])).map((Name) => ({ Name }));
        }

        async createNetwork({ Name }: { Name: string }) {
            mockNetworks.add(Name);
            return { id: Name };
        }

        getNetwork(name: string) {
            // Like the daemon: only running containers count as attached.
            const attached = () => [...mockContainers].filter(([, c]) => c.running && c.networks.has(name)).map(([id]) => id);
            return {
                inspect: async () => {
                    requireNetwork(name);
                    return { Containers: Object.fromEntries(attached().map((id) => [id, {}])) };
                },
                connect: async ({ Container }: { Container: string }) => {
                    requireNetwork(name);
                    mockContainers.get(Container)!.networks.add(name);
                },
                disconnect: async ({ Container }: { Container: string }) => {
                    mockContainers.get(Container)!.networks.delete(name);
                },
                remove: async () => {
                    requireNetwork(name);
                    if (attached().length > 0) {
                        throw Object.assign(new Error(`network ${name} has active endpoints`), { statusCode: 403 });
                    }
                    mockNetworks.delete(name);
                },
            };
        }
    };
});

import { sessionPool } from './pool';
import { aggressiveBulkNetworkCleanup, getOrCreateSessionNetwork } from './networkManager';

/** Acquire a container the way index.ts does and return the networks it is on. */
async function networksOf(sessionId: string, language: string): Promise<string[]> {
    const networkName = await getOrCreateSessionNetwork(sessionId);
    const containerId = await sessionPool.getOrCreateContainer(language, sessionId, networkName);
    const container = mockContainers.get(containerId)!;
    expect(container.running).toBe(true);
    return [...container.networks];
}

describe('session isolation', () => {
    it.each(['python', 'javascript', 'cpp', 'java', 'sql'])(
        'attaches a %s container to its session network only',
        async (language) => {
            expect(await networksOf(`only-${language}`, language)).toEqual([`coderunner-session-only-${language}`]);
        },
    );

    it('gives two sessions no network in common', async () => {
        const a = await networksOf('a', 'python');
        const b = await networksOf('b', 'python');
        expect(a.filter((name) => b.includes(name))).toEqual([]);
    });

    it('lets containers of the same session reach each other', async () => {
        const python = await networksOf('same', 'python');
        const node = await networksOf('same', 'javascript');
        expect(python).toEqual(node);
    });

    it('keeps active sessions connected during a bulk network cleanup', async () => {
        const networkName = await getOrCreateSessionNetwork('active');
        const containerId = await sessionPool.getOrCreateContainer('python', 'active', networkName);
        const emptyNetwork = await getOrCreateSessionNetwork('left-over');

        await aggressiveBulkNetworkCleanup();

        expect(mockNetworks.has(emptyNetwork)).toBe(false);
        expect(mockNetworks.has(networkName)).toBe(true);
        expect([...mockContainers.get(containerId)!.networks]).toContain(networkName);
    });
});
