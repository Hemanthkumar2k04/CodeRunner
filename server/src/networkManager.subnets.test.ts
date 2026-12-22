/**
 * Subnet allocation tests, run against an in-memory stand-in for Docker that
 * rejects overlapping subnets the way the real daemon does.
 */

// name -> subnet. Prefixed with "mock" so the jest.mock factory may use it.
const mockNetworks = new Map<string, string>();
const mockStats = { rejected: 0 };

// Plain functions rather than jest.fn(): the `resetMocks` option would strip them.
jest.mock('./dockerClient', () => ({
    createNetwork: async ({ name, subnet }: { name: string; subnet: string }) => {
        if (new Set(mockNetworks.values()).has(subnet)) {
            mockStats.rejected++;
            throw new Error('invalid pool request: Pool overlaps with other one on this address space');
        }
        mockNetworks.set(name, subnet);
        return name;
    },
    networkExists: async (name: string) => mockNetworks.has(name),
    inspectNetwork: async (name: string) => {
        if (!mockNetworks.has(name)) throw new Error('no such network');
        return { created: new Date(0).toISOString(), subnet: mockNetworks.get(name), containerCount: 0 };
    },
    removeNetwork: async (name: string) => { mockNetworks.delete(name); }, // 404 is swallowed, as in dockerClient
    listNetworks: async (prefix: string) => [...mockNetworks.keys()].filter((n) => n.startsWith(prefix)),
    pruneNetworks: async () => {
        const names = [...mockNetworks.keys()].filter((n) => n.startsWith('coderunner-session-'));
        names.forEach((n) => mockNetworks.delete(n));
        return names;
    },
}));

const TOTAL_CAPACITY = 8192;
const subnetOf = (sessionId: string) => mockNetworks.get(`coderunner-session-${sessionId}`);

/** Load a fresh module so every test starts with an empty allocator. */
function loadNetworkManager(): typeof import('./networkManager') {
    jest.resetModules();
    return require('./networkManager');
}

describe('subnet allocation', () => {
    const originalEnv = process.env;

    beforeEach(() => {
        process.env = { ...originalEnv };
        delete process.env.DOCKER_SUBNET_POOL1;
        delete process.env.DOCKER_SUBNET_POOL2;
        mockNetworks.clear();
        mockStats.rejected = 0;
        jest.spyOn(console, 'error').mockImplementation(() => undefined);
    });

    afterEach(() => {
        process.env = originalEnv;
        jest.restoreAllMocks();
    });

    it('carves /28 subnets out of the default pools', async () => {
        const nm = loadNetworkManager();
        for (let i = 0; i <= 16; i++) await nm.createSessionNetwork(`s${i}`);

        expect(subnetOf('s0')).toBe('10.201.0.0/28');
        expect(subnetOf('s1')).toBe('10.201.0.16/28');
        expect(subnetOf('s15')).toBe('10.201.0.240/28');
        expect(subnetOf('s16')).toBe('10.201.1.0/28');
    });

    it('keeps working after more sessions than there are subnets', async () => {
        const nm = loadNetworkManager();
        for (let i = 0; i < TOTAL_CAPACITY + 50; i++) {
            await nm.createSessionNetwork(`s${i}`);
            await nm.deleteSessionNetwork(`s${i}`);
        }

        expect(nm.getSubnetStats().activeSubnets).toBe(0);
    });

    it('never offers a subnet that is still in use when it wraps around', async () => {
        const nm = loadNetworkManager();
        await nm.createSessionNetwork('long-lived');
        for (let i = 0; i < TOTAL_CAPACITY + 50; i++) {
            await nm.createSessionNetwork(`s${i}`);
            await nm.deleteSessionNetwork(`s${i}`);
        }

        expect(mockStats.rejected).toBe(0);
        expect(subnetOf('long-lived')).toBe('10.201.0.0/28');
    });

    it('fails when every subnet is in use, and recovers once one is freed', async () => {
        const nm = loadNetworkManager();
        // Fill the allocator without paying for the overlap check on each network
        for (let i = 0; i < TOTAL_CAPACITY; i++) {
            await nm.createSessionNetwork(`s${i}`);
            mockNetworks.delete(`coderunner-session-s${i}`);
        }
        await expect(nm.createSessionNetwork('extra')).rejects.toThrow('all address pools exhausted');

        await nm.deleteSessionNetwork('s5000');
        await expect(nm.createSessionNetwork('extra')).resolves.toBe('coderunner-session-extra');
    });

    it('releases the subnet when the network was already removed outside the server', async () => {
        const nm = loadNetworkManager();
        await nm.createSessionNetwork('gone');
        mockNetworks.clear();
        await nm.deleteSessionNetwork('gone');

        expect(nm.getSubnetStats().activeSubnets).toBe(0);
    });

    it('releases subnets of networks pruned by the emergency cleanup', async () => {
        const nm = loadNetworkManager();
        for (let i = 0; i < 5; i++) await nm.createSessionNetwork(`s${i}`);
        await nm.emergencyNetworkCleanup();

        expect(nm.getSubnetStats().activeSubnets).toBe(0);
    });

    it('moves on to another subnet when one is taken by something outside CodeRunner', async () => {
        mockNetworks.set('someone-elses-network', '10.201.0.0/28');
        const nm = loadNetworkManager();
        await nm.getOrCreateSessionNetwork('s0');

        expect(subnetOf('s0')).toBe('10.201.0.16/28');
        expect(nm.getSubnetStats().activeSubnets).toBe(1);
    });

    it('uses the pools set through DOCKER_SUBNET_POOL1/2', async () => {
        process.env.DOCKER_SUBNET_POOL1 = '10.210';
        process.env.DOCKER_SUBNET_POOL2 = '10.211';
        const nm = loadNetworkManager();
        for (let i = 0; i <= 4096; i++) {
            await nm.createSessionNetwork(`s${i}`);
            if (i > 0 && i < 4096) mockNetworks.delete(`coderunner-session-s${i}`);
        }

        expect(subnetOf('s0')).toBe('10.210.0.0/28');
        expect(subnetOf('s4096')).toBe('10.211.0.0/28');
    });
});
