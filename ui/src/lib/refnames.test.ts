import { afterEach, describe, expect, it, vi } from 'vitest';
import { decls, ids, me, ME, records } from '../../tests/fixtures';
import { api, type Agent, type RecordQuery } from './api/ops';
import { backlinkNames, kindSegment, namesOf, subjectNames } from './refnames';

const wordsOf = async (space: string) => decls[space] ?? [];

/** A `records.query` of the fixtures that answers `self.id in params.ids`. */
function fakeQuery() {
  return vi.spyOn(api, 'queryAll').mockImplementation(async (space: string, body: RecordQuery) => {
    const wanted = (body.params?.ids ?? []) as string[];
    return records().filter((r) => r.space === space && r.kind === body.of && wanted.includes(r.id));
  });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe('refnames', () => {
  it('reads the kind segment of a thing id', () => {
    expect(kindSegment(ids.eth0)).toBe('port');
    expect(kindSegment('no id')).toBeNull();
  });

  it('names records with one query per space and kind', async () => {
    const query = fakeQuery();
    const names = await namesOf(
      [
        { space: 'phy', kind: 'physical/rack', id: ids.rack },
        { space: 'phy', kind: 'physical/rack', id: ids.rack2 },
        { space: 'phy', kind: 'physical/rack', id: ids.rack },
      ],
      {},
      wordsOf,
    );
    expect(query).toHaveBeenCalledTimes(1);
    expect(names.get(ids.rack)).toBe('Rack A1');
    expect(names.get(ids.rack2)).toBe('Rack A2');
  });

  it('names the records of backlinks by the kind of the field', async () => {
    const query = fakeQuery();
    const names = await backlinkNames(
      [
        { space: 'phy', thing: ids.eth0, field: 'physical/port.device' },
        { space: 'phy', thing: ids.eth1, field: 'physical/port.device' },
      ],
      {},
      wordsOf,
    );
    expect(query).toHaveBeenCalledTimes(1);
    expect(names.get(ids.eth0)).toBe('eth0');
    expect(names.get(ids.eth1)).toBe('eth1');
  });

  it('keeps no name when the query fails', async () => {
    vi.spyOn(api, 'queryAll').mockRejectedValue(new Error('down'));
    const names = await backlinkNames([{ space: 'phy', thing: ids.eth0, field: 'physical/port.device' }], {}, wordsOf);
    expect(names.size).toBe(0);
  });

  it('names the person and the agents of the person', () => {
    const agent = { id: `agent:${'0'.repeat(26)}`, handle: 'avery/bot' } as Agent;
    const names = subjectNames(me, [agent]);
    expect(names.get(ME)).toBe('avery');
    expect(names.get(agent.id)).toBe('avery/bot');
    expect(subjectNames(null, []).size).toBe(0);
  });
});
