import { describe, expect, it } from 'vitest';
import { addOutput, addTyped, type OutputEntry } from './console';

/** What a console shows after these: output as text, what was typed as `[text]`. */
function show(...events: (string | [string] | { type: OutputEntry['type']; data: string })[]): string[] {
  const output = events.reduce<OutputEntry[]>((output, event) => {
    if (Array.isArray(event)) return addTyped(output, event[0]);
    return addOutput(output, typeof event === 'string' ? { type: 'stdout', data: event } : event);
  }, []);
  return output.map(({ data, typed }) => data + (typed === undefined ? '' : `[${typed}]`));
}

describe('a console', () => {
  it('shows what was typed after the prompt, and goes on below', () => {
    expect(show('Student: ', ['Ananya\n'], 'Hello Ananya\nAge: ', ['20\n'], 'Bye\n')).toEqual(['Student: [Ananya\n]', 'Hello Ananya\n', 'Age: [20\n]', 'Bye\n']);
  });

  it('shows it on a line of its own if there is no prompt', () => {
    expect(show('Two numbers\n', ['1\n'], ['2\n'], '3\n')).toEqual(['Two numbers\n', '[1\n]', '[2\n]', '3\n']);
    // Also if it was typed before the program asks, and if several lines were pasted
    expect(show(['1\n2\n'], 'First: Second: 3\n')).toEqual(['[1\n2\n]', 'First: Second: 3\n']);
  });

  it('puts the pieces of a line together', () => {
    expect(show('a', 'b', 'c\nd\ne', 'f')).toEqual(['abc\n', 'd\n', 'ef']);
    expect(show('.'.repeat(9_999), '..', '.')).toEqual(['.'.repeat(10_001), '.']);
  });

  it('begins a new line for errors and notes', () => {
    expect(show('n = ', { type: 'stderr', data: 'Stopped' }, { type: 'system', data: '\n[Over]' })).toEqual(['n = ', 'Stopped', '\n', '[Over]']);
  });

  it('keeps colours until they are switched off', () => {
    const [red, bold, off] = ['\x1b[31m', '\x1b[1m', '\x1b[0m'];
    expect(show(`${red}a\n${bold}b`, 'c\n', { type: 'stderr', data: 'd\n' }, `e${off}\nf`)).toEqual([`${red}a\n`, `${red}${bold}bc\n`, 'd\n', `${red}${bold}e${off}\n`, 'f']);
  });
});
