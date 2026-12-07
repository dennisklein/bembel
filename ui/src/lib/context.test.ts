import { describe, expect, it } from 'vitest';
import {
  contextLabel,
  decideEdit,
  formatContext,
  parseContext,
  readAtOf,
  staleContextNotice,
  withReadAt,
  type ContextInfo,
} from './context';

const BR = 'br_01JF3Y00000000000000000101';
const CS = 'cs_01JF3Y00000000000000000200';
const main: ContextInfo = { readAt: { context: { kind: 'main' }, asOf: null } };
const onBranch = (space: string, state: 'open' | 'joined' = 'open'): ContextInfo => ({
  readAt: { context: { kind: 'branch', id: BR }, asOf: null },
  branch: { id: BR, space, name: 'new-rack', state },
});
const inSet: ContextInfo = {
  readAt: { context: { kind: 'changeset', id: CS }, asOf: null },
  changeSet: {
    id: CS,
    title: 'Rack refresh',
    state: 'open',
    branches: [{ id: 'br_01JF3Y00000000000000000103', space: 'net', name: 'refresh-net', state: 'open' }],
  },
};

describe('context text', () => {
  it('parses and formats the three forms', () => {
    expect(parseContext('main')).toEqual({ kind: 'main' });
    expect(parseContext(`branch:${BR}`)).toEqual({ kind: 'branch', id: BR });
    expect(parseContext(`changeset:${CS}`)).toEqual({ kind: 'changeset', id: CS });
    expect(parseContext('branch:nonsense')).toBeNull();
    expect(formatContext({ kind: 'branch', id: BR })).toBe(`branch:${BR}`);
  });

  it('reads context and as_of from a URL and marks a bad value', () => {
    const good = readAtOf(new URLSearchParams(`context=branch:${BR}&as_of=2026-01-01T00:00:00Z`));
    expect(good.invalid).toBe(false);
    expect(good.readAt).toEqual({ context: { kind: 'branch', id: BR }, asOf: '2026-01-01T00:00:00Z' });
    expect(readAtOf(new URLSearchParams('context=bad')).invalid).toBe(true);
  });

  it('writes main as no parameter', () => {
    const search = withReadAt(new URLSearchParams('q=x&context=main'), main.readAt);
    expect(search.toString()).toBe('q=x');
  });

  it('labels each context', () => {
    expect(contextLabel(main)).toBe('Main');
    expect(contextLabel(onBranch('phy'))).toBe('Branch new-rack in phy');
    expect(contextLabel(inSet)).toBe('Change set Rack refresh');
    expect(contextLabel({ readAt: { context: { kind: 'main' }, asOf: '2026-01-01T00:00:00Z' } })).toBe(
      'Main, as of 2026-01-01T00:00:00Z',
    );
  });

  it('opens a joined branch or a stopped change set as main', () => {
    expect(staleContextNotice(onBranch('phy', 'joined'))).toMatch(/is joined\. The page shows main\./);
    expect(staleContextNotice({ ...inSet, changeSet: { ...inSet.changeSet!, state: 'stopped' } })).toMatch(/stopped/);
    expect(staleContextNotice(onBranch('phy'))).toBeNull();
  });
});

describe('edit rules', () => {
  const base = { space: 'phy', canWrite: true };

  it('on main, one space opens a branch and more spaces open a change set', () => {
    expect(decideEdit({ ...base, info: main })).toEqual({ mode: 'open-branch', space: 'phy' });
    expect(decideEdit({ ...base, info: main, screenSpaces: ['phy', 'net'] })).toEqual({
      mode: 'open-change-set',
      space: 'phy',
    });
  });

  it('on a branch of the space, edits go to the branch', () => {
    expect(decideEdit({ ...base, info: onBranch('phy') })).toEqual({ mode: 'edit', space: 'phy', branch: BR });
  });

  it('on a branch of another space, the field is read only with a change set action', () => {
    const d = decideEdit({ ...base, info: onBranch('net') });
    expect(d).toMatchObject({
      mode: 'read-only',
      reason: 'other-space',
      hint: 'Owned by phy. Open a change set to edit.',
      action: { kind: 'open-change-set', branch: BR, space: 'phy' },
    });
  });

  it('in a change set, a space without a branch asks to add the space', () => {
    expect(decideEdit({ ...base, info: inSet })).toEqual({ mode: 'add-space', space: 'phy', changeSet: CS });
    expect(decideEdit({ ...base, space: 'net', info: inSet })).toEqual({
      mode: 'edit',
      space: 'net',
      branch: 'br_01JF3Y00000000000000000103',
    });
  });

  it('as_of, computed, denied and missing permission are read only', () => {
    const past: ContextInfo = { readAt: { context: { kind: 'main' }, asOf: '2026-01-01T00:00:00Z' } };
    expect(decideEdit({ ...base, info: past })).toMatchObject({ mode: 'read-only', reason: 'as-of' });
    expect(decideEdit({ ...base, info: main, writable: false })).toMatchObject({ reason: 'computed' });
    expect(decideEdit({ ...base, info: main, denied: true })).toMatchObject({ reason: 'no-access', hint: 'No access.' });
    expect(decideEdit({ ...base, info: main, canWrite: false, ownerTeam: 'dc-ops' })).toMatchObject({
      reason: 'no-permission',
      hint: 'Read only. Owned by the team dc-ops.',
    });
  });

  it('a joined branch takes no edit', () => {
    expect(decideEdit({ ...base, info: onBranch('phy', 'joined') })).toMatchObject({ reason: 'branch-final' });
  });
});
