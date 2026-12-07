import { describe, expect, it } from 'vitest';
import { decls, uses } from '../../tests/fixtures';
import type { Declaration } from './api/ops';
import { alias, aspectsOf, defaultColumns, edgeEnds, formSections, listValues, parentField, pinSpace, resolveColumn, titleField, wordOf } from './words';

const phy = decls.phy;
const device = phy.find((d) => d.name === 'physical/device')!;
const cable = phy.find((d) => d.name === 'physical/cable')!;
const vlan = decls.net[0];

describe('words', () => {
  it('splits references', () => {
    expect(alias('phy:physical/device@1')).toBe('device');
    expect(pinSpace('phy:physical/device@1')).toBe('phy');
    expect(pinSpace('physical/device')).toBeNull();
    expect(wordOf('phy:physical/device@1')).toBe('physical/device');
  });

  it('finds title, parent, ends, aspects and lists', () => {
    expect(titleField(device)?.path).toBe('physical/device.name');
    expect(parentField(device)?.path).toBe('physical/device.rack');
    expect(edgeEnds(cable).a?.name).toBe('a');
    expect(edgeEnds(cable).b?.name).toBe('b');
    expect(aspectsOf('physical/device', phy).map((d) => d.name)).toEqual(['ops/monitoring']);
    expect(listValues(phy)['physical/device-role']).toEqual(['server', 'switch', 'pdu']);
  });

  it('takes a plain required field as title before an import key', () => {
    const prefix = {
      word: 'kind',
      name: 'network/prefix',
      description: 'A prefix.',
      fields: {
        vrf: { type: 'ref', target: 'network/vrf', required: true },
        cidr: { type: 'cidr', required: true },
        'ona-ref': { type: 'string', key: 'ona-ref' },
      },
    } as unknown as Declaration;
    expect(titleField(prefix)?.path).toBe('network/prefix.cidr');
    expect(titleField(cable)?.path).toBe('physical/cable.label');
  });

  it('builds the default table: keys, title, state, then the 6 most filled fields', () => {
    const columns = defaultColumns(device, aspectsOf('physical/device', phy), uses);
    expect(columns.map((c) => c.id)).toEqual([
      'physical/device.name',
      'state',
      'physical/device.role',
      'physical/device.rack',
      'physical/device.mount',
      'physical/device.height',
      'physical/device.full-depth',
      'physical/device.position',
    ]);
    expect(defaultColumns(vlan, [], {}).map((c) => c.id)).toEqual(['network/vlan.vid', 'network/vlan.name']);
  });

  it('puts a key field that no record fills after the title', () => {
    const empty = { records: 2, applicable: 2, fill_rate: 1, rules: [], screens: 0, fields: { vid: 0, name: 1 } };
    expect(defaultColumns(vlan, [], { [vlan.name]: empty }).map((c) => c.id)).toEqual(['network/vlan.name', 'network/vlan.vid']);
  });

  it('builds form sections and folds fields under 10 %', () => {
    const sections = formSections(device, aspectsOf('physical/device', phy), uses);
    expect(sections.map((s) => s.title)).toEqual(['Device', 'Ops/monitoring']);
    expect(sections[0].folded.map((f) => f.name)).toEqual(['serial']);
    expect(sections[0].fields.some((f) => f.name === 'serial')).toBe(false);
  });

  it('resolves screen columns', () => {
    expect(resolveColumn('device.serial', phy)).toMatchObject({ id: 'physical/device.serial', source: 'field' });
    expect(resolveColumn('physical/device.serial', phy)).toMatchObject({ id: 'physical/device.serial' });
    expect(resolveColumn('d.serial', phy, { d: 'phy:physical/device@1' })).toMatchObject({ id: 'physical/device.serial' });
    expect(resolveColumn('state', phy)).toMatchObject({ source: 'state' });
    expect(resolveColumn('self.device.height * 2', phy)).toMatchObject({ source: 'computed' });
  });
});
