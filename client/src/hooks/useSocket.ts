import { useEffect, useCallback } from 'react';
import { connectSocket, disconnectSocket, getSocket, waitForConnection, isConnected } from '@/lib/socket';
import { describeLanguage } from '@/lib/file-utils';
import { useEditorStore } from '@/stores/useEditorStore';

interface ExecutionFile {
  name: string;
  content: string;
  toBeExec?: boolean;
}

const generateSessionId = (): string => {
  return `${Date.now()}-${Math.random().toString(36).substr(2, 9)}`;
};

export const useSocket = () => {
  // Initialize socket connection on mount
  useEffect(() => {
    connectSocket();
  }, []);

  const runCode = useCallback(
    async (fileId: string, filePath: string, files: ExecutionFile[], language: string) => {
      const store = useEditorStore.getState();
      const sessionId = generateSessionId();

      // Create or reset console for this file
      store.createConsole(fileId, filePath, sessionId);
      store.appendOutputToConsole(fileId, {
        type: 'system',
        data: `[Connecting to server...]\n`,
      });

      // Wait for connection if not already connected
      const connected = await waitForConnection();
      if (!connected) {
        store.appendOutputToConsole(fileId, {
          type: 'stderr',
          data: 'Error: Could not connect to server. Please check if the server is running.',
        });
        store.setConsoleRunning(fileId, false);
        return;
      }

      const socket = getSocket();
      store.appendOutputToConsole(fileId, {
        type: 'system',
        data: `[Running ${describeLanguage(filePath)} code...]\n`,
      });

      console.log('[useSocket] Emitting run event:', { sessionId, language, files });
      socket!.emit('run', { sessionId, language, files });
    },
    []
  );

  /** Send whole lines to a program. Returns whether that was possible. */
  const sendInput = useCallback((fileId: string, input: string): boolean => {
    const socket = getSocket();
    const store = useEditorStore.getState();
    const console = store.getConsoleByFileId(fileId);
    if (!socket?.connected || !console?.isRunning) return false;
    // Several programs can run at once, so say which one this is for
    socket.emit('input', input, console.sessionId);
    store.appendTypedToConsole(fileId, input);
    return true;
  }, []);

  const stopCode = useCallback((fileId: string) => {
    const socket = getSocket();
    const store = useEditorStore.getState();
    if (socket?.connected) {
      const console = store.getConsoleByFileId(fileId);
      if (console) {
        socket.emit('stop', { sessionId: console.sessionId });
        store.appendOutputToConsole(fileId, {
          type: 'system',
          data: '[Execution stopped by user]\n',
        });
        store.setConsoleRunning(fileId, false);
      }
    }
  }, []);

  const disconnect = useCallback(() => {
    disconnectSocket();
  }, []);

  return {
    runCode,
    sendInput,
    stopCode,
    disconnect,
    isConnected,
  };
};
