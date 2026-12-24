import { io, Socket } from 'socket.io-client';
import { useEditorStore } from '@/stores/useEditorStore';
import { useServerStore } from '@/stores/useServerStore';

let socket: Socket | null = null;
let connectionPromise: Promise<void> | null = null;

const attachListeners = (sock: Socket) => {
  // Remove any existing listeners first to avoid duplicates
  sock.off('output');
  sock.off('exit');
  sock.off('error');
  sock.off('internet');

  // Sent on every connection, and when it changes
  sock.on('internet', (data: { on: boolean }) => useServerStore.setState({ internet: data.on }));

  sock.on('output', (data: { sessionId: string; type: 'stdout' | 'stderr'; data: string }) => {
    const store = useEditorStore.getState();
    const consoleState = Object.values(store.consoles).find(c => c.sessionId === data.sessionId);
    if (consoleState) {
      store.appendOutputToConsole(consoleState.fileId, { type: data.type, data: data.data });
    }
  });

  sock.on('exit', (data: { sessionId: string; code: number; executionTime?: number }) => {
    const store = useEditorStore.getState();
    const consoleState = Object.values(store.consoles).find(c => c.sessionId === data.sessionId);
    if (consoleState) {
      store.appendOutputToConsole(consoleState.fileId, {
        type: 'system',
        data: `\n[Process exited with code ${data.code}]`,
      });
      store.setConsoleRunning(consoleState.fileId, false);
      // If it had to wait for someone to type, or was stopped, the time says nothing about the program
      if (data.executionTime !== undefined && data.code !== -1 && !consoleState.hasInput) {
        store.setConsoleExecutionTime(consoleState.fileId, data.executionTime);
      }
    }
  });

  sock.on('error', (data: { sessionId?: string; message: string }) => {
    const store = useEditorStore.getState();
    if (data.sessionId) {
      const consoleState = Object.values(store.consoles).find(c => c.sessionId === data.sessionId);
      if (consoleState) {
        store.appendOutputToConsole(consoleState.fileId, {
          type: 'stderr',
          data: `Error: ${data.message}`,
        });
        store.setConsoleRunning(consoleState.fileId, false);
      }
    }
  });
};

export const connectSocket = (): Socket => {
  if (!socket) {
    // The server that the page came from. During development, Vite passes this on (see vite.config.ts)
    socket = io({
      transports: ['websocket', 'polling'],
      reconnection: true,
      reconnectionAttempts: 5,
      reconnectionDelay: 1000,
      autoConnect: true,
    });

    connectionPromise = new Promise((resolve) => {
      if (socket!.connected) {
        resolve();
      } else {
        socket!.once('connect', () => {
          resolve();
        });
      }
    });

    socket.on('connect', () => {
      console.log('[Socket] Connected to server:', socket?.id);
    });

    socket.on('disconnect', (reason) => {
      console.log('[Socket] Disconnected:', reason);
      useServerStore.setState({ internet: null });
    });

    socket.on('connect_error', (error) => {
      console.error('[Socket] Connection error:', error.message);
    });

    // Attach output/exit/error listeners
    attachListeners(socket);
  }

  return socket;
};

export const waitForConnection = async (): Promise<boolean> => {
  if (!socket) {
    connectSocket();
  }
  if (socket?.connected) {
    return true;
  }
  try {
    await connectionPromise;
    return socket?.connected ?? false;
  } catch {
    return false;
  }
};

export const disconnectSocket = (): void => {
  if (socket) {
    socket.disconnect();
    socket = null;
    connectionPromise = null;
  }
};

export const getSocket = (): Socket | null => {
  return socket;
};

export const isConnected = (): boolean => {
  return socket?.connected ?? false;
};

export type { Socket };
