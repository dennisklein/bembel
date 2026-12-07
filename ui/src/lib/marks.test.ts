import { describe, expect, it } from 'vitest';
import type { RecordDiff } from './api/ops';
import { markOf, marksOf, RACK_PLACE_FIELDS, removedOf } from './marks';

const thing = 'example/phy:device/01JF3Y00000000000000000010';
const pos = 'physical/device.position';
const role = 'physical/device.role';

function diff(base: RecordDiff['base'], ours: RecordDiff['ours'], theirs: RecordDiff['theirs']): RecordDiff {
  return { thing, kind: 'physical/device', base, ours, theirs };
}

describe('marks', () => {
  it('marks added, removed, moved and changed records', () => {
    expect(markOf(diff(null, { [pos]: { from: 1, to: 2 } }, null))).toBe('added');
    expect(markOf(diff({ [role]: 'a' }, null, { [role]: 'a' }))).toBe('removed');
    const moved = diff({ [pos]: { from: 1, to: 2 } }, { [pos]: { from: 3, to: 4 } }, { [pos]: { from: 1, to: 2 } });
    expect(markOf(moved, RACK_PLACE_FIELDS)).toBe('moved');
    expect(markOf(moved)).toBe('changed');
    expect(markOf(diff({ [role]: 'a' }, { [role]: 'a' }, { [role]: 'a' }))).toBeNull();
  });

  it('marks a conflict when main changed the same field to another value', () => {
    expect(markOf(diff({ [role]: 'a' }, { [role]: 'b' }, { [role]: 'c' }))).toBe('conflict');
    expect(markOf(diff({ [role]: 'a' }, { [role]: 'b' }, { [role]: 'b' }))).toBe('changed');
    expect(markOf(diff({ [role]: 'a' }, { [role]: 'b' }, null))).toBe('conflict');
  });

  it('keeps the values on main and lists the removed records of a kind', () => {
    const items = [diff({ [role]: 'a' }, null, { [role]: 'b' })];
    const { marks, base } = marksOf(items);
    expect(marks[thing]).toBe('removed');
    expect(base[thing]).toEqual({ [role]: 'b' });
    expect(removedOf(items, 'physical/device')).toEqual([thing]);
    expect(removedOf(items, 'physical/rack')).toEqual([]);
  });
});
