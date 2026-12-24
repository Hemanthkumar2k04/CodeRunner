/** What a console shows: the output of a program, and what was typed for it. */

export interface OutputEntry {
  type: 'stdout' | 'stderr' | 'system';
  /** Whole lines, or one that is not finished yet, such as a prompt. */
  data: string;
  /** What the user typed after it. The server has no terminal, so programs do not repeat it. */
  typed?: string;
  timestamp: number;
}

/** A line that is longer goes on in another entry, so that dots without end do not slow the page down. */
const LONGEST_LINE = 10_000;

/** Whether something can still be added to the line. */
export const isOpen = (entry: OutputEntry | undefined): entry is OutputEntry =>
  entry !== undefined && entry.typed === undefined && !entry.data.endsWith('\n') && entry.data.length < LONGEST_LINE;

/** The codes for colours that still apply at the end of a text. */
function coloursAfter(text: string): string {
  const [sinceReset] = text.split(/\x1b\[0*m/).slice(-1); // eslint-disable-line no-control-regex
  return sinceReset.match(/\x1b\[[\d;]*m/g)?.join('') ?? ''; // eslint-disable-line no-control-regex
}

/** Add output. A line can come in several pieces, but errors and notes begin on a new one. */
export function addOutput(output: OutputEntry[], { type, data }: Pick<OutputEntry, 'type' | 'data'>): OutputEntry[] {
  const all = [...output];
  const last = all.at(-1);
  if (isOpen(last) && last.type === type) {
    const end = data.indexOf('\n') + 1 || data.length;
    all[all.length - 1] = { ...last, data: last.data + data.slice(0, end) };
    data = data.slice(end);
  }
  const lines = data.lastIndexOf('\n') + 1;
  for (const part of [data.slice(0, lines), data.slice(lines)].filter(Boolean)) {
    const colours = coloursAfter(all.filter((entry) => entry.type === type).at(-1)?.data ?? '');
    all.push({ type, data: colours + part, timestamp: Date.now() });
  }
  return all;
}

/** Add what was typed, with the line break: after the prompt if there is one, as in a terminal. */
export function addTyped(output: OutputEntry[], typed: string): OutputEntry[] {
  const last = output.at(-1);
  if (isOpen(last)) return [...output.slice(0, -1), { ...last, typed }];
  return [...output, { type: 'stdout', data: '', typed, timestamp: Date.now() }];
}
