/**
 * Production-level configuration management
 * All configurable values are centralized here
 * Environment variables override defaults
 */

import { logger } from './logger';

export const config = {
  // === Server Configuration ===
  server: {
    port: parseInt(process.env.PORT || '3000', 10),
    host: process.env.HOST || '0.0.0.0',
    env: process.env.NODE_ENV || 'development',
    logLevel: process.env.LOG_LEVEL || 'info',
  },

  // === Docker Configuration ===
  docker: {
    // Resource limits per container
    memory: process.env.DOCKER_MEMORY || '512m',
    memoryPython: process.env.DOCKER_MEMORY_PYTHON || '2048m', // Python workloads (numpy/pandas) can exceed generic cap
    memorySQL: process.env.DOCKER_MEMORY_SQL || '1024m', // SQL containers need more memory
    cpus: process.env.DOCKER_CPUS || '0.5',
    cpusNotebook: process.env.DOCKER_CPUS_NOTEBOOK || '1', // Notebook kernels get more CPU

    // Timeouts
    timeout: process.env.DOCKER_TIMEOUT || '30s', // Process execution timeout
    commandTimeout: parseInt(process.env.DOCKER_CMD_TIMEOUT || '15000', 10), // Docker command timeout (ms)
  },

  // === Network Configuration ===
  network: {
    // Session network naming and lifecycle
    sessionNetworkPrefix: process.env.NETWORK_PREFIX || 'coderunner-session-',
    networkDriver: 'bridge',
    networkLabel: 'type=coderunner',

    // Subnet allocation pools — override via env vars if these clash with your LAN.
    // Pick any two 10.x.0.0/16 ranges not used by machines on your network.
    // Defaults: 10.201.x.x and 10.202.x.x (safe for most labs).
    // Example: DOCKER_SUBNET_POOL1=10.210 DOCKER_SUBNET_POOL2=10.211
    subnetPools: (() => {
      const p1 = (process.env.DOCKER_SUBNET_POOL1 || '10.201').replace(/\.$/, '');
      const p2 = (process.env.DOCKER_SUBNET_POOL2 || '10.202').replace(/\.$/, '');
      return [
        { name: 'pool1', base: p1, cidr: `${p1}.0.0/16`, capacity: 4096 },
        { name: 'pool2', base: p2, cidr: `${p2}.0.0/16`, capacity: 4096 },
      ];
    })(),
  },

  // === Session Container Management ===
  sessionContainers: {
    // TTL and cleanup
    ttl: parseInt(process.env.SESSION_TTL || '90000', 10), // 90 seconds (increased from 30s for better reuse)
    cleanupInterval: parseInt(process.env.CLEANUP_INTERVAL || '30000', 10), // 30 seconds
    orphanedNetworkAge: parseInt(process.env.ORPHANED_NETWORK_AGE || '300000', 10), // 5 minutes

    // Concurrency control for parallel execution requests
    maxConcurrentSessions: parseInt(process.env.MAX_CONCURRENT_SESSIONS || '50', 10),

    // Pooling configuration
    maxPerSession: parseInt(process.env.MAX_CONTAINERS_PER_SESSION || '10', 10),
    autoCleanup: process.env.AUTO_CLEANUP !== 'false',
    preWarmPool: process.env.PREWARM_POOL === 'true',

    // Performance: skip container cleanup for stateless languages (js, cpp, java)
    // Safe because putArchive overwrites files atomically each run
    skipStatelessCleanup: process.env.SKIP_STATELESS_CLEANUP !== 'false',
  },

  // === Execution Queue Configuration ===
  executionQueue: {
    maxQueueSize: parseInt(process.env.MAX_QUEUE_SIZE || '200', 10),
    queueTimeout: parseInt(process.env.QUEUE_TIMEOUT || '60000', 10), // ms
    enablePriorityQueue: process.env.ENABLE_PRIORITY_QUEUE !== 'false',
  },

  // === Container Runtime Images ===
  runtimes: {
    python: {
      image: process.env.PYTHON_RUNTIME_IMAGE || 'python-runtime',
      language: 'python',
    },
    cpp: {
      image: process.env.CPP_RUNTIME_IMAGE || 'cpp-runtime',
      language: 'cpp',
    },
    javascript: {
      image: process.env.JAVASCRIPT_RUNTIME_IMAGE || 'javascript-runtime',
      language: 'javascript',
    },
    java: {
      image: process.env.JAVA_RUNTIME_IMAGE || 'java-runtime',
      language: 'java',
    },
    sql: {
      image: process.env.POSTGRES_RUNTIME_IMAGE || 'postgres-runtime',
      language: 'sql',
    },
  },

  // === Logging and Monitoring ===
  logging: {
    format: process.env.LOG_FORMAT || 'text', // 'text' or 'json'
    requestLogging: process.env.REQUEST_LOGGING !== 'false',
    errorDetails: process.env.NODE_ENV === 'development',
  },

  // === File Management ===
  files: {
    tempDir: process.env.TEMP_DIR || '/tmp',
    maxFileSize: parseInt(process.env.MAX_FILE_SIZE || '10485760', 10), // 10MB
    maxFilesPerSession: parseInt(process.env.MAX_FILES_PER_SESSION || '50', 10),
  },
} as const;

/**
 * Validate configuration at startup
 */
export function validateConfig(): void {
  if (config.server.port < 1 || config.server.port > 65535) {
    throw new Error(`Invalid port: ${config.server.port}`);
  }

  const validRuntimes = Object.keys(config.runtimes);
  if (validRuntimes.length === 0) {
    throw new Error('No runtime images configured');
  }

  const poolBases = config.network.subnetPools.map((pool) => pool.base);
  for (const base of poolBases) {
    const octets = base.split('.');
    if (octets.length !== 2 || !octets.every((octet) => /^\d{1,3}$/.test(octet) && Number(octet) <= 255)) {
      throw new Error(`Invalid Docker subnet pool: "${base}". Use the first two octets only, e.g. DOCKER_SUBNET_POOL1=10.210`);
    }
  }
  if (new Set(poolBases).size !== poolBases.length) {
    throw new Error(`DOCKER_SUBNET_POOL1 and DOCKER_SUBNET_POOL2 must be different (both are "${poolBases[0]}")`);
  }

  const totalSubnetCapacity = config.network.subnetPools.reduce((sum, pool) => sum + pool.capacity, 0);
  logger.info('Config', `Network capacity: ${totalSubnetCapacity} concurrent sessions`);
}

/**
 * Get runtime configuration by language
 */
export function getRuntimeConfig(language: string) {
  const runtime = config.runtimes[language as keyof typeof config.runtimes];
  if (!runtime) {
    throw new Error(`Unsupported language: ${language}`);
  }
  return runtime;
}
