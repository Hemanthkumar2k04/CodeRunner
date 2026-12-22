/**
 * The cleanup job removes session containers the pool does not know about. It
 * must not mistake a container that is still starting for one of those.
 */

interface FakeContainer {
    id: string;
    created: number;
    labels: Record<string, string>;
}

// Prefixed with "mock" so the jest.mock factory may use them.
const mockContainers = new Map<string, FakeContainer>();
const mockHooks = {
    lastId: 0,
    afterCreate: async () => undefined as void, // the container exists, but its ID has not reached the pool
    waitForHealthy: async () => undefined as void, // the container runs, but Postgres is not ready
};

// Plain functions rather than jest.fn(): the `resetMocks` option would strip them.
jest.mock('./dockerClient', () => ({
    createContainer: async ({ labels }: { labels: Record<string, string> }) => {
        // Unique in the first 12 characters, which the pool compares, like real IDs.
        const id = String(++mockHooks.lastId).padStart(12, '0').padEnd(64, 'f');
        mockContainers.set(id, { id, created: Date.now(), labels });
        await mockHooks.afterCreate();
        return id;
    },
    startContainer: async () => undefined,
    waitForHealthy: () => mockHooks.waitForHealthy(),
    execInContainer: async () => ({ stdout: '', stderr: '', exitCode: 0 }),
    listContainers: async () => [...mockContainers.values()],
    removeContainers: async (ids: string[]) => ids.forEach((id) => mockContainers.delete(id)),
}));

import { sessionPool } from './pool';

/** A promise that stays pending until `release` is called. */
function gate() {
    let release!: () => void;
    const opened = new Promise<void>((resolve) => { release = resolve; });
    return { opened, release };
}

/** Let every already queued promise callback run. */
const settle = () => new Promise((resolve) => setImmediate(resolve));

const acquire = (sessionId: string, language = 'sql') =>
    sessionPool.getOrCreateContainer(language, sessionId, `coderunner-session-${sessionId}`);

describe('cleanup of unknown containers', () => {
    beforeEach(() => {
        mockContainers.clear();
        mockHooks.afterCreate = async () => undefined;
        mockHooks.waitForHealthy = async () => undefined;
    });

    it('keeps a SQL container that is waiting for Postgres', async () => {
        const postgres = gate();
        mockHooks.waitForHealthy = () => postgres.opened;
        const pending = acquire('sql');
        await settle();
        expect(mockContainers.size).toBe(1);

        await sessionPool.cleanupExpiredContainers();
        postgres.release();

        expect(mockContainers.has(await pending)).toBe(true);
    });

    it('keeps a container whose ID the pool has not received yet', async () => {
        const response = gate();
        mockHooks.afterCreate = () => response.opened;
        const pending = acquire('new', 'python');
        await settle();
        expect(mockContainers.size).toBe(1);

        await sessionPool.cleanupExpiredContainers();
        response.release();

        expect(mockContainers.has(await pending)).toBe(true);
    });

    it('keeps the slower of two containers starting for the same session and language', async () => {
        // The first acquisition holds the mutex; the other two then start at the same time.
        const gates = [gate(), gate(), gate()];
        let calls = 0;
        mockHooks.waitForHealthy = () => gates[calls++].opened;
        const pending = [acquire('busy'), acquire('busy'), acquire('busy')];
        await settle();
        gates[0].release();
        await settle();
        expect(mockContainers.size).toBe(3);
        gates[1].release();
        await settle();

        await sessionPool.cleanupExpiredContainers();
        gates[2].release();

        await Promise.all(pending);
        expect(mockContainers.size).toBe(3);
    });

    it('still removes containers nobody is starting', async () => {
        const postgres = gate();
        mockHooks.waitForHealthy = () => postgres.opened;
        const pending = acquire('starting');
        await settle();
        const labels = { type: 'coderunner-session', session: 'left-over', language: 'sql' };
        mockContainers.set('left-over', { id: 'left-over', created: 0, labels });

        await sessionPool.cleanupExpiredContainers();
        postgres.release();
        await pending;

        expect(mockContainers.has('left-over')).toBe(false);
    });

    it('removes a container that failed to start', async () => {
        mockHooks.waitForHealthy = async () => { throw new Error('Postgres never became ready'); };
        await expect(acquire('failed')).rejects.toThrow('Postgres never became ready');
        expect(mockContainers.size).toBe(1);

        await sessionPool.cleanupExpiredContainers();

        expect(mockContainers.size).toBe(0);
    });
});
