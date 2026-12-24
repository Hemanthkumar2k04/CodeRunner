import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useEditorStore } from '@/stores/useEditorStore';
import { Console } from './Console';

const socket = vi.hoisted(() => ({ connected: true, emit: vi.fn() }));
vi.mock('@/lib/socket', () => ({ connectSocket: vi.fn(), disconnectSocket: vi.fn(), waitForConnection: vi.fn(), isConnected: vi.fn(), getSocket: () => socket }));

const store = useEditorStore.getState();
const sent = () => socket.emit.mock.calls.map(([, lines]) => lines);
const field = () => screen.getByLabelText<HTMLTextAreaElement>('Input for the program');

beforeEach(() => {
  socket.connected = true;
  store.createConsole('file', 'main.py', 'run');
  store.appendOutputToConsole('file', { type: 'stdout', data: 'Student: ' });
  render(<Console isMinimized={false} onToggleMinimize={() => {}} />);
});

describe('typing for a program', () => {
  it('sends a line, and keeps it after the prompt', async () => {
    await userEvent.type(field(), 'Ananya{Enter}');
    expect(socket.emit).toHaveBeenCalledExactlyOnceWith('input', 'Ananya\n', 'run');
    expect(field().value).toBe('');
    const { output, hasInput } = useEditorStore.getState().consoles.file;
    expect(output).toMatchObject([{ data: 'Student: ', typed: 'Ananya\n' }]);
    expect(hasInput).toBe(true);
  });

  it('sends the whole line wherever the cursor is, and empty lines, too', async () => {
    await userEvent.type(field(), 'Ananya{ArrowLeft}{ArrowLeft}{Enter}{Enter}');
    expect(sent()).toEqual(['Ananya\n', '\n']);
  });

  it('sends pasted lines together, and keeps what comes after them', async () => {
    await userEvent.click(field());
    await userEvent.paste('1\n2\nabc');
    expect(sent()).toEqual(['1\n2\n']);
    expect(field().value).toBe('abc');
  });

  it('does not send while an input method is choosing a word', () => {
    fireEvent.change(field(), { target: { value: 'அ' } });
    fireEvent.keyDown(field(), { key: 'Enter', isComposing: true });
    expect(sent()).toEqual([]);
    fireEvent.keyDown(field(), { key: 'Enter' });
    expect(sent()).toEqual(['அ\n']);
  });

  it('keeps the text if the server cannot be reached', async () => {
    socket.connected = false;
    await userEvent.type(field(), 'Ananya{Enter}');
    expect(field().value).toBe('Ananya');
    expect(sent()).toEqual([]);
  });
});
