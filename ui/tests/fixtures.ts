// A small landscape for the tests: a physical space with a site, a room, a
// rack with devices, ports and a cable; a network space; branches, a change
// set and a screen. The unit tests and the mocked API use it.

import type { components } from '../src/lib/api/schema';

type S = components['schemas'];

/** A ULID that is valid Crockford base 32. */
export const ulid = (n: number): string => `01JF3Y${String(n).padStart(20, '0')}`;
export const thing = (space: string, kind: string, n: number): string => `example/${space}:${kind}/${ulid(n)}`;

export const ME = `person:${ulid(900)}`;
export const OTHER = `person:${ulid(901)}`;
export const NOW = '2026-03-02T10:00:00Z';

export const ids = {
  site: thing('phy', 'site', 1),
  room: thing('phy', 'room', 2),
  rack: thing('phy', 'rack', 3),
  rack2: thing('phy', 'rack', 4),
  srv1: thing('phy', 'device', 10),
  sw1: thing('phy', 'device', 11),
  pdu1: thing('phy', 'device', 12),
  srv2: thing('phy', 'device', 13),
  eth0: thing('phy', 'port', 20),
  eth1: thing('phy', 'port', 21),
  ge1: thing('phy', 'port', 22),
  ge2: thing('phy', 'port', 23),
  eth2: thing('phy', 'port', 24),
  cable1: thing('phy', 'cable', 30),
  vlan: thing('net', 'vlan', 40),
  review: `br_${ulid(100)}`,
  mine: `br_${ulid(101)}`,
  joined: `br_${ulid(102)}`,
  netInSet: `br_${ulid(103)}`,
  changeSet: `cs_${ulid(200)}`,
  hold: `hold_${ulid(300)}`,
};

export const spaces: S['Space'][] = [
  {
    name: 'phy',
    title: 'Physical',
    kind: 'native',
    owner_team: 'dc-ops',
    packs: ['physical'],
    settings: { join_policy: 'four-eyes', direct_main: [], profile_gates: [], languages: ['en'], chat: true },
    words_version: 3,
    last_seq: 120,
  },
  {
    name: 'net',
    title: 'Network',
    kind: 'native',
    owner_team: 'net-ops',
    packs: [],
    settings: { join_policy: 'owner', direct_main: [], profile_gates: [], languages: [], chat: true },
    words_version: 1,
    last_seq: 40,
  },
];

export const teams: S['Team'][] = [
  { id: `team:${ulid(910)}`, handle: 'dc-ops', oidc_group: 'dc-ops', title: 'Data centre operations' },
  { id: `team:${ulid(911)}`, handle: 'net-ops', oidc_group: 'net-ops', title: 'Network operations' },
];

const avery: S['SubjectInfo'] = { id: ME, kind: 'person', handle: 'avery', disabled: false };
const blake: S['SubjectInfo'] = { id: OTHER, kind: 'person', handle: 'blake', disabled: false };

export const me: S['Me'] = {
  subject: avery,
  teams: [teams[0]],
  grants: [{ id: 'grant_1', subject: avery, role: 'editor', space: 'phy', created_at: NOW }],
  auth: 'browser-session',
  scopes: [],
  spaces: null,
  csrf: 'csrf-token-1',
  session: { expires_at: '2099-01-01T00:00:00Z', idle_expires_at: '2099-01-01T00:00:00Z', idle_timeout: 'PT8H' },
  ui: {
    help_url: 'https://help.example.org/bembel',
    accessibility_statement_url: 'https://example.org/accessibility',
    feedback_url: 'https://example.org/feedback',
  },
};

export const permissions: { [space: string]: S['Permission'][] } = {
  '': ['space.read'],
  phy: ['space.read', 'branch.write', 'join.request', 'join.approve'],
  net: ['space.read'],
};

const lifeCycle = (states: string[]): S['LifeCycle'] => ({
  states,
  initial: states[0],
  transitions: Object.fromEntries(states.slice(0, -1).map((s, i) => [s, [states[i + 1]]])),
});

export const decls: { [space: string]: S['Declaration'][] } = {
  phy: [
    {
      word: 'kind',
      name: 'physical/site',
      description: 'A site with rooms.',
      release: 1,
      fields: { name: { type: 'string', required: true } },
    },
    {
      word: 'kind',
      name: 'physical/room',
      description: 'A room of a site.',
      release: 1,
      fields: {
        name: { type: 'string', required: true },
        site: { type: 'ref', target: 'physical/site', parent: true },
      },
    },
    {
      word: 'kind',
      name: 'physical/rack',
      description: 'A rack with units.',
      release: 1,
      fields: {
        name: { type: 'string', required: true },
        room: { type: 'ref', target: 'physical/room', parent: true },
        height: { type: 'integer', min: 1, max: 60 },
      },
    },
    {
      word: 'kind',
      name: 'physical/device',
      description: 'A device in a rack or in stock.',
      release: 1,
      fields: {
        name: { type: 'string', required: true, label: 'Name' },
        role: { type: 'enum', list: 'physical/device-role' },
        rack: { type: 'ref', target: 'physical/rack', parent: true },
        mount: { type: 'enum', list: 'physical/mount' },
        position: { type: 'units' },
        face: { type: 'enum', list: 'physical/face' },
        side: { type: 'enum', list: 'physical/side' },
        height: { type: 'integer', from: 'type' },
        'full-depth': { type: 'boolean' },
        serial: { type: 'string' },
        firmware: { type: 'string', mode: 'both', sources: ['inventory'] },
        power: { type: 'integer', compute: 'self.device.height * 100' },
      },
      life_cycle: lifeCycle(['planned', 'delivered', 'installed', 'active', 'removed']),
    },
    {
      word: 'kind',
      name: 'physical/port',
      description: 'A port of a device.',
      release: 1,
      fields: {
        name: { type: 'string', required: true },
        device: { type: 'ref', target: 'physical/device' },
        media: { type: 'string' },
      },
    },
    {
      word: 'kind',
      name: 'physical/cable',
      description: 'A cable between two ports.',
      release: 1,
      fields: {
        label: { type: 'string' },
        a: { type: 'ref', target: 'physical/port', end: 'a' },
        b: { type: 'ref', target: 'physical/port', end: 'b' },
      },
      life_cycle: lifeCycle(['planned', 'installed', 'removed']),
    },
    { word: 'list', name: 'physical/device-role', description: 'Roles.', values: [{ value: 'server' }, { value: 'switch' }, { value: 'pdu' }] },
    { word: 'list', name: 'physical/mount', description: 'Mounts.', values: [{ value: 'rack' }, { value: 'zero-u' }, { value: 'none' }] },
    { word: 'list', name: 'physical/face', description: 'Faces.', values: [{ value: 'front' }, { value: 'rear' }] },
    { word: 'list', name: 'physical/side', description: 'Sides.', values: [{ value: 'left' }, { value: 'right' }] },
    {
      word: 'aspect',
      name: 'ops/monitoring',
      description: 'Monitoring of a device.',
      release: 1,
      applies_to: ['physical/device'],
      fields: { check: { type: 'string', description: 'The name of the check.' } },
    },
    {
      word: 'profile',
      name: 'physical/ready',
      description: 'A device that is ready for service.',
      applies_to: ['physical/device'],
      requires: ['physical/device.serial'],
      no_sketch: true,
    },
  ],
  net: [
    {
      word: 'kind',
      name: 'network/vlan',
      description: 'A VLAN.',
      release: 1,
      fields: { name: { type: 'string', required: true }, vid: { type: 'integer', key: 'vid' } },
    },
  ],
};

export function words(space: string): S['Word'][] {
  return (decls[space] ?? []).map((d, i) => ({
    name: d.name,
    type: d.word,
    release: d.release ?? 1,
    revision: 1,
    state: 'active',
    published: true,
    seq: i + 1,
    declaration: d as S['Word']['declaration'],
  }));
}

export const uses: { [word: string]: S['WordUse'] } = {
  'physical/device': {
    records: 4,
    applicable: 4,
    fill_rate: 0.8,
    rules: [],
    screens: 1,
    fields: {
      name: 1,
      role: 0.9,
      rack: 0.9,
      mount: 0.9,
      position: 0.7,
      face: 0.5,
      side: 0.2,
      height: 0.8,
      'full-depth': 0.8,
      serial: 0.05,
      firmware: 0.5,
      power: 0.6,
    },
  },
  'ops/monitoring': { records: 4, applicable: 4, fill_rate: 0.5, rules: [], screens: 0, fields: { check: 0.5 } },
};

const rec = (id: string, kind: string, values: S['Record']['values'], extra: Partial<S['Record']> = {}): S['Record'] => ({
  id,
  space: id.split('/')[1].split(':')[0],
  kind,
  sketch: false,
  seq: 5,
  is_home: true,
  values,
  estimates: [],
  allowed: ['read', 'write'],
  denied: [],
  ...extra,
});

export function records(): S['Record'][] {
  return [
    rec(ids.site, 'physical/site', { 'physical/site.name': 'Site A' }),
    rec(ids.room, 'physical/room', { 'physical/room.name': 'Room 1', 'physical/room.site': ids.site }),
    rec(ids.rack, 'physical/rack', {
      'physical/rack.name': 'Rack A1',
      'physical/rack.room': ids.room,
      'physical/rack.height': 12,
    }),
    rec(ids.rack2, 'physical/rack', {
      'physical/rack.name': 'Rack A2',
      'physical/rack.room': ids.room,
      'physical/rack.height': 12,
    }),
    rec(
      ids.srv1,
      'physical/device',
      {
        'physical/device.name': 'srv-01',
        'physical/device.role': 'server',
        'physical/device.rack': ids.rack,
        'physical/device.mount': 'rack',
        'physical/device.position': { from: 1, to: 2 },
        'physical/device.height': 2,
        'physical/device.full-depth': true,
        'physical/device.firmware': '1.2',
        'ops/monitoring.check': 'ping',
      },
      {
        state: 'active',
        seq: 7,
        fields: { 'physical/device.power': 200 },
        observed: { 'physical/device.firmware': [{ value: '1.3', source: 'inventory', as_of: NOW }] },
      },
    ),
    rec(
      ids.sw1,
      'physical/device',
      {
        'physical/device.name': 'sw-01',
        'physical/device.role': 'switch',
        'physical/device.rack': ids.rack,
        'physical/device.mount': 'rack',
        'physical/device.position': { from: 10, to: 10 },
        'physical/device.face': 'front',
        'physical/device.height': 1,
        'physical/device.full-depth': false,
      },
      { state: 'active', seq: 8 },
    ),
    rec(
      ids.pdu1,
      'physical/device',
      {
        'physical/device.name': 'pdu-01',
        'physical/device.role': 'pdu',
        'physical/device.rack': ids.rack,
        'physical/device.mount': 'zero-u',
        'physical/device.side': 'left',
      },
      { state: 'installed', seq: 9 },
    ),
    rec(
      ids.srv2,
      'physical/device',
      {
        'physical/device.name': 'srv-02',
        'physical/device.role': 'server',
        'physical/device.rack': ids.rack,
        'physical/device.mount': 'none',
        'physical/device.height': 1,
        'physical/device.full-depth': true,
      },
      { state: 'planned', seq: 10, sketch: true, estimates: ['physical/device.height'] },
    ),
    rec(ids.eth0, 'physical/port', { 'physical/port.name': 'eth0', 'physical/port.device': ids.srv1 }),
    rec(ids.eth1, 'physical/port', { 'physical/port.name': 'eth1', 'physical/port.device': ids.srv1 }),
    rec(ids.eth2, 'physical/port', { 'physical/port.name': 'eth2', 'physical/port.device': ids.srv1 }),
    rec(ids.ge1, 'physical/port', { 'physical/port.name': 'ge-0/0/1', 'physical/port.device': ids.sw1 }),
    rec(ids.ge2, 'physical/port', { 'physical/port.name': 'ge-0/0/2', 'physical/port.device': ids.sw1 }),
    rec(
      ids.cable1,
      'physical/cable',
      { 'physical/cable.label': 'C-001', 'physical/cable.a': ids.eth0, 'physical/cable.b': ids.ge1 },
      { state: 'installed' },
    ),
    rec(ids.vlan, 'network/vlan', { 'network/vlan.name': 'servers', 'network/vlan.vid': 100 }),
  ];
}

export const branches: S['Branch'][] = [
  { id: ids.review, space: 'phy', name: 'move-sw-01', is_main: false, author: OTHER, visibility: 'space', state: 'review', opened_seq: 100 },
  { id: ids.mine, space: 'phy', name: 'new-rack', is_main: false, author: ME, visibility: 'space', state: 'open', opened_seq: 110 },
  { id: ids.joined, space: 'phy', name: 'old-work', is_main: false, author: ME, visibility: 'space', state: 'joined', opened_seq: 50, joined_seq: 60 },
  {
    id: ids.netInSet,
    space: 'net',
    name: 'refresh-net',
    is_main: false,
    author: ME,
    visibility: 'space',
    state: 'open',
    opened_seq: 30,
    change_set: ids.changeSet,
  },
];

export const holds: S['Hold'][] = [
  {
    id: ids.hold,
    space: 'phy',
    pool: `${ids.rack}#front`,
    span: { from: 5, to: 6 },
    change_set: `cs_${ulid(201)}`,
    expires_at: '2099-01-01T00:00:00Z',
    state: 'active',
  },
];

export const changeSet: S['ChangeSet'] = {
  id: ids.changeSet,
  title: 'Rack refresh',
  author: ME,
  state: 'open',
  branches: [branches[3]],
  holds: [],
};

export const forecast: S['Forecast'] = {
  branch: ids.review,
  hash: 'sha256:forecast-1',
  result: {
    words: [],
    records: [
      {
        thing: ids.sw1,
        change: 'changed',
        values: { 'physical/device.position': { from: 11, to: 11 } },
        estimates: [],
        sketch: false,
      },
    ],
    conflicts: [],
    findings: {
      new: [
        {
          thing: ids.sw1,
          rule: 'physical/rack-power',
          level: 'warning',
          message: 'Rack A1 draws more power than its capacity.',
          first_seq: 101,
        },
      ],
      cleared: [],
      accepted: [],
    },
    gates: [{ gtype: 'profile', profile: 'physical/ready', passes: true }],
  },
  counts: { created: 0, changed: 1, retired: 0, deleted: 0 },
  four_eyes: true,
  read_set: {},
  created_at: NOW,
};

export const diff: S['DiffItem'][] = [
  {
    thing: ids.sw1,
    kind: 'physical/device',
    base: { 'physical/device.name': 'sw-01', 'physical/device.position': { from: 10, to: 10 } },
    ours: { 'physical/device.name': 'sw-01', 'physical/device.position': { from: 11, to: 11 } },
    theirs: { 'physical/device.name': 'sw-01', 'physical/device.position': { from: 10, to: 10 } },
  },
];

export const screen: S['Screen'] = {
  id: `scr_${ulid(400)}`,
  name: 'racks',
  team: 'dc-ops',
  reach: 'team',
  revision: 2,
  declaration: {
    screen: 'racks',
    title: 'Racks of Site A',
    reach: 'team',
    params: { rack: { type: 'ref', target: 'physical/rack' } },
    layout: {
      split: 'horizontal',
      sizes: [1, 2],
      items: [{ split: 'vertical', items: [{ panel: 'tree' }, { panel: 'card' }] }, { panel: 'rack' }],
    },
    panels: [
      { id: 'tree', view: 'tree', of: 'phy:physical/rack@1' },
      { id: 'card', view: 'card', of: 'selection(tree)' },
      { id: 'rack', view: 'rack', of: 'phy:physical/rack@1', where: 'self.id == params.rack' },
    ],
    links: [{ from: 'tree', selection: 'params.rack' }],
  },
};

export const history: S['CloudEvent'][] = [
  {
    specversion: '1.0',
    id: 'ev-2',
    source: 'example/phy',
    type: 'bembel.record.updated',
    time: NOW,
    bembelspace: 'phy',
    bembelbranch: ids.mine,
    bembelseq: 112,
    bembelactor: ME,
    bembelorigin: 'ui',
    datacontenttype: 'application/json',
    data: {},
  },
  {
    specversion: '1.0',
    id: 'ev-1',
    source: 'example/phy',
    type: 'bembel.record.created',
    time: NOW,
    bembelspace: 'phy',
    bembelbranch: 'main',
    bembelseq: 7,
    bembelactor: ME,
    bembelorigin: 'ui',
    datacontenttype: 'application/json',
    data: {},
  },
];

export const findings: S['Finding'][] = [
  { thing: ids.srv1, rule: 'physical/rack-power', level: 'warning', message: 'Rack A1 draws more power than its capacity.', first_seq: 80 },
];

export const exportTargets: S['Target'][] = [
  { space: 'net', name: 'zone-example', declaration: { kind: 'bind' }, revision: 1, generation: 4 },
];

export const exportBuilds: S['Build'][] = [
  {
    id: `build_${ulid(420)}`,
    target: 'zone-example',
    generation: 4,
    snapshot: {},
    state: 'built',
    report: { files: { added: 0, changed: 0, deleted: 0 } },
    created_at: NOW,
    deployments: [],
  },
];

export const grants: S['Grant'][] = [
  { id: 'grant_1', subject: avery, role: 'editor', space: 'phy', created_at: NOW },
  { id: 'grant_2', subject: blake, role: 'admin', space: null, created_at: NOW },
];

/** A command result with `n` events and the given new findings. */
export function commandResult(n: number, added: S['Finding'][] = []): S['CommandResult'] {
  return {
    events: Array.from({ length: n }, (_, i) => ({
      specversion: '1.0',
      id: `ev-new-${i}`,
      source: 'example/phy',
      type: 'bembel.record.updated',
      time: NOW,
      bembelspace: 'phy',
      bembelbranch: 'main',
      bembelseq: 200 + i,
      bembelactor: ME,
      bembelorigin: 'ui',
      datacontenttype: 'application/json',
      data: {},
    })),
    findings: { added, cleared: [] },
    head: 200 + n,
  };
}
