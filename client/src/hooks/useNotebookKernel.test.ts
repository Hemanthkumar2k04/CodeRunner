import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useNotebookKernel } from './useNotebookKernel';

const socket = vi.hoisted(() => {
  const listeners = new Map<string, (data: unknown) => void>();
  return { listeners, emit: vi.fn(), on: (event: string, listen: (data: unknown) => void) => listeners.set(event, listen), off: (event: string) => listeners.delete(event) };
});
vi.mock('@/lib/socket', () => ({ connectSocket: () => socket, getSocket: () => socket }));

const say = (event: string, data: object = {}) => act(() => socket.listeners.get(event)?.(data));
/** What the server was asked to do. */
const sent = () => socket.emit.mock.calls.map(([event, data]) => (event === 'kernel:execute' ? `${data.kernelId} runs ${data.cellId}` : event));
const open = () => {
  const { result } = renderHook(() => useNotebookKernel('book'));
  act(() => void vi.advanceTimersByTime(150)); // it starts a kernel by itself
  return {
    run: (...cells: string[]) => act(() => cells.forEach((cell) => result.current.executeCell(cell, `print("${cell}")`))),
    state: (cell: string) => result.current.getCellExecution(cell)?.status,
    printed: (cell: string) => result.current.getCellExecution(cell)?.outputs.map(({ content }) => content),
    get status() { return result.current.kernelStatus; },
    get error() { return result.current.error; },
  };
};
const started = (kernelId = 'k1') => say('kernel:started', { notebookId: 'book', kernelId });

beforeEach(() => {
  vi.useFakeTimers();
  socket.emit.mockClear();
  return () => void vi.useRealTimers();
});

describe('cells that are run too early', () => {
  it('wait for the kernel, and then run in their order', () => {
    const book = open();
    book.run('a', 'b');
    expect([book.state('a'), book.state('b')]).toEqual(['waiting', 'waiting']);
    expect(sent()).toEqual(['kernel:start']);
    started();
    expect(sent()).toEqual(['kernel:start', 'k1 runs a', 'k1 runs b']);
    say('kernel:execution_started', { kernelId: 'k1', cellId: 'a', executionCount: 1 });
    expect([book.state('a'), book.state('b')]).toEqual(['running', 'waiting']);
    say('kernel:cell_complete', { kernelId: 'k1', cellId: 'a' });
    expect([book.state('a'), book.state('b')]).toEqual(['finished', 'waiting']);
  });

  it('start the kernel again if it is dead, once', () => {
    const book = open();
    started();
    say('kernel:error', { notebookId: 'book', error: 'The kernel stopped.' });
    say('kernel:status', { kernelId: 'k1', status: 'dead' });
    expect(book.error).toBe('The kernel stopped.');
    book.run('a', 'b');
    expect(book.error).toBeNull();
    expect(sent()).toEqual(['kernel:start', 'kernel:start']);
    started('k2');
    expect(sent().slice(2)).toEqual(['k2 runs a', 'k2 runs b']);
  });

  it('are not run if there is no kernel for them, which can be seen', () => {
    const book = open();
    book.run('a');
    say('kernel:error', { notebookId: 'book', error: 'Too many notebooks are open.' });
    say('kernel:status', { kernelId: null, status: 'dead' });
    expect(book.state('a')).toBe('error');
    expect(book.printed('a')).toEqual(['This cell was not run.']);
    expect(book.error).toBe('Too many notebooks are open.');
    // And not later either, when nobody expects it any more
    started();
    expect(sent()).toEqual(['kernel:start']);
  });
});

describe('a kernel that is busy', () => {
  it('gets the next cells at once, as the server keeps them in order', () => {
    const book = open();
    started();
    book.run('a');
    say('kernel:status', { kernelId: 'k1', status: 'busy' });
    book.run('b');
    expect(sent()).toEqual(['kernel:start', 'k1 runs a', 'k1 runs b']);
    expect(book.state('b')).toBe('waiting');
  });
});

describe('without a connection', () => {
  it('ends the cells, says so, and starts a new kernel', () => {
    const book = open();
    started();
    book.run('a', 'b');
    say('kernel:execution_started', { kernelId: 'k1', cellId: 'a', executionCount: 1 });
    say('kernel:output', { kernelId: 'k1', cellId: 'a', type: 'stdout', content: 'half' });
    say('disconnect');
    expect(book.printed('a')).toEqual(['half', 'This cell was not run to its end.']);
    expect(book.printed('b')).toEqual(['This cell was not run.']);
    act(() => void vi.advanceTimersByTime(150));
    started('k2');
    expect(book.status).toBe('idle');
    expect(book.error).toMatch(/the variables are gone/);
  });
});
