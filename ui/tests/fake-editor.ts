// An editor for unit tests: it decides as told and records each batch.
import { vi } from 'vitest';
import type { Command } from '../src/lib/api/ops';
import type { EditDecision } from '../src/lib/context';
import type { Editor } from '../src/lib/edit.svelte';

export interface FakeEditor extends Editor {
  batches: Command[][];
  decision: EditDecision;
}

export function fakeEditor(decision: EditDecision = { mode: 'edit', space: 'phy', branch: 'br_01JF3Y00000000000000000101' }): FakeEditor {
  const editor: FakeEditor = {
    batches: [],
    decision,
    decide: vi.fn((space: string, options: { writable?: boolean; denied?: boolean } = {}) => {
      if (options.denied) return { mode: 'read-only', reason: 'no-access', hint: 'No access.' } as const;
      if (options.writable === false) {
        return { mode: 'read-only', reason: 'computed', hint: 'Read only: the engine or a source gives this value.' } as const;
      }
      return editor.decision.mode === 'read-only' ? editor.decision : { ...editor.decision, space };
    }),
    submit: vi.fn(async (_decision: EditDecision, commands: Command[]) => {
      editor.batches.push(commands);
      return true;
    }),
    openChangeSet: vi.fn(async () => {}),
  };
  return editor;
}
