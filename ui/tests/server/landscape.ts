// The landscape that the setup writes to the server, and the calls that
// write it. All writes go through the public contract with the session of
// the browser, as the UI sends them.
import type { APIRequestContext } from '@playwright/test';
import fs from 'node:fs';

export const SEED_FILE = 'test-results/server-seed.json';

/** The ids that the tests use. */
export interface Seed {
  rack: string;
  rack2: string;
  /** A device that the branch moves. */
  moved: string;
  /** A device that the branch adds. */
  added: string;
  /** A half-depth device on the front face, with a facet in e2enet. */
  switch: string;
  prefix: string;
  /** An open branch in e2ephy. */
  branch: string;
  /** A joined branch in e2ephy. */
  joined: string;
}

export function readSeed(): Seed {
  return JSON.parse(fs.readFileSync(SEED_FILE, 'utf8')) as Seed;
}

type Json = { [key: string]: unknown };

/** A small client of the contract with the CSRF value of the session. */
export class Contract {
  private n = 0;

  constructor(
    private readonly request: APIRequestContext,
    private readonly url: string,
    private readonly csrf: string,
  ) {}

  async call<T = Json>(method: string, path: string, body?: unknown): Promise<T> {
    const answer = await this.request.fetch(`${this.url}/v1${path}`, {
      method,
      headers: {
        Origin: this.url,
        'X-Bembel-Csrf': this.csrf,
        'Idempotency-Key': `e2e-${Date.now()}-${this.n++}`,
        ...(body === undefined ? {} : { 'Content-Type': 'application/json' }),
      },
      data: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await answer.text();
    if (!answer.ok()) throw new Error(`${method} ${path}: ${answer.status()} ${text.slice(0, 300)}`);
    return (text ? JSON.parse(text) : {}) as T;
  }

  async query(space: string, of: string, where?: string): Promise<{ id: string; values: Json }[]> {
    return (await this.call<{ items: { id: string; values: Json }[] }>('POST', `/spaces/${space}/records/query`, { of, ...(where ? { where } : {}) })).items;
  }

  async commands(space: string, branch: string, commands: Json[]): Promise<{ events: { thing?: string }[] }> {
    return this.call('POST', `/spaces/${space}/branches/${branch}/commands`, { commands });
  }

  /** Forecasts, approves with all new warnings and joins a branch. */
  async join(space: string, branch: string): Promise<void> {
    const forecast = await this.call<{ hash: string; result: { findings: { new: { thing: string; rule: string; level: string }[] } } }>(
      'POST',
      `/spaces/${space}/branches/${branch}/forecast`,
    );
    const accept = forecast.result.findings.new.filter((f) => f.level !== 'stop').map((f) => ({ thing: f.thing, rule: f.rule }));
    await this.call('POST', `/spaces/${space}/branches/${branch}/request-review`, {});
    await this.call('POST', `/spaces/${space}/branches/${branch}/approve`, { forecast_hash: forecast.hash, accept });
    await this.call('POST', `/spaces/${space}/branches/${branch}/join`, { forecast_hash: forecast.hash });
  }

  async branchNamed(space: string, name: string): Promise<{ id: string; state: string } | undefined> {
    const branches = (await this.call<{ items: { id: string; name: string; state: string }[] }>('GET', `/spaces/${space}/branches`)).items;
    return branches.find((b) => b.name === name);
  }
}

const name = (r: { values: Json }, field: string) => r.values[field];

/** Writes the landscape once. A second run finds it and only reads the ids. */
export async function seed(api: Contract, team: string): Promise<Seed> {
  const spaces = (await api.call<{ items: { name: string }[] }>('GET', '/spaces')).items.map((s) => s.name);
  if (!spaces.includes('e2ephy')) {
    await api.call('POST', '/spaces', { name: 'e2ephy', title: 'E2E physical', kind: 'native', owner_team: team, packs: ['physical'] });
  }
  if (!spaces.includes('e2enet')) {
    await api.call('POST', '/spaces', { name: 'e2enet', title: 'E2E network', kind: 'native', owner_team: team, packs: ['network'] });
  }

  if (!(await api.query('e2ephy', 'physical/rack')).length) {
    const branch = await api.call<{ id: string }>('POST', '/spaces/e2ephy/branches', { name: 'build' });
    await api.commands('e2ephy', branch.id, [
      { op: 'record.create', kind: 'physical/site', set: { 'physical/site.name': 'Site E2E' } },
      { op: 'record.create', kind: 'physical/room', set: { 'physical/room.name': 'Room 1', 'physical/room.site': '$0' } },
      { op: 'record.create', kind: 'physical/rack', set: { 'physical/rack.name': 'E1', 'physical/rack.room': '$1', 'physical/rack.height': 42 } },
      { op: 'record.create', kind: 'physical/rack', set: { 'physical/rack.name': 'E2', 'physical/rack.room': '$1', 'physical/rack.height': 42 } },
      { op: 'record.create', kind: 'physical/device-type', set: { 'physical/device-type.vendor': 'Example', 'physical/device-type.model': 'Server 2U', 'physical/device-type.height': 2, 'physical/device-type.full-depth': true } },
      { op: 'record.create', kind: 'physical/device-type', set: { 'physical/device-type.vendor': 'Example', 'physical/device-type.model': 'Switch 1U', 'physical/device-type.height': 1, 'physical/device-type.full-depth': false } },
      { op: 'record.create', kind: 'physical/device', set: { 'physical/device.name': 'srv-a', 'physical/device.type': '$4', 'physical/device.mount': 'rack', 'physical/device.serial': 'E2E-0001' } },
      { op: 'record.create', kind: 'physical/device', set: { 'physical/device.name': 'sw-a', 'physical/device.type': '$5', 'physical/device.mount': 'rack', 'physical/device.face': 'front' } },
      { op: 'pool.allocate', pool: '$2#front', holder: '$6', span: { from: 10, to: 11 }, strategy: 'exact' },
      { op: 'pool.allocate', pool: '$2#front', holder: '$7', span: { from: 40, to: 40 }, strategy: 'exact' },
    ]);
    await api.join('e2ephy', branch.id);
  }
  const racks = await api.query('e2ephy', 'physical/rack');
  const rack = racks.find((r) => name(r, 'physical/rack.name') === 'E1')!;
  const rack2 = racks.find((r) => name(r, 'physical/rack.name') === 'E2')!;
  const devices = await api.query('e2ephy', 'physical/device');
  const moved = devices.find((d) => name(d, 'physical/device.name') === 'srv-a')!;
  const sw = devices.find((d) => name(d, 'physical/device.name') === 'sw-a')!;

  if (!(await api.query('e2enet', 'network/prefix')).length) {
    const branch = await api.call<{ id: string }>('POST', '/spaces/e2enet/branches', { name: 'subnet' });
    await api.commands('e2enet', branch.id, [
      { op: 'record.create', kind: 'network/vrf', set: { 'network/vrf.name': 'default' } },
      { op: 'record.create', kind: 'network/prefix', set: { 'network/prefix.vrf': '$0', 'network/prefix.cidr': '198.51.100.0/24', 'network/prefix.role': 'subnet' } },
      {
        op: 'word.put',
        declaration: {
          word: 'aspect',
          name: `${team}/mgmt`,
          description: 'The management VLAN of a device.',
          applies_to: ['e2ephy:physical/device@1'],
          fields: { vlan: { type: 'integer' } },
        },
      },
    ]);
    await api.join('e2enet', branch.id);
    const facet = await api.call<{ id: string }>('POST', '/spaces/e2enet/branches', { name: 'mgmt-sw-a' });
    await api.commands('e2enet', facet.id, [{ op: 'record.create', thing: sw.id, set: { [`${team}/mgmt.vlan`]: 7 } }]);
    await api.join('e2enet', facet.id);
  }
  const prefix = (await api.query('e2enet', 'network/prefix'))[0];

  let open = await api.branchNamed('e2ephy', 'move');
  if (!open) {
    const branch = await api.call<{ id: string }>('POST', '/spaces/e2ephy/branches', { name: 'move' });
    const type = (await api.query('e2ephy', 'physical/device-type')).find((t) => name(t, 'physical/device-type.model') === 'Server 2U')!;
    await api.commands('e2ephy', branch.id, [
      { op: 'pool.release', pool: `${rack.id}#front`, holder: moved.id },
      { op: 'pool.allocate', pool: `${rack.id}#front`, holder: moved.id, span: { from: 20, to: 21 }, strategy: 'exact' },
      { op: 'record.create', kind: 'physical/device', set: { 'physical/device.name': 'srv-b', 'physical/device.type': type.id, 'physical/device.mount': 'rack' } },
      { op: 'pool.allocate', pool: `${rack.id}#front`, holder: '$2', span: { from: 30, to: 31 }, strategy: 'exact' },
    ]);
    open = { id: branch.id, state: 'open' };
  }
  const added = (await api.call<{ items: { id: string; values: Json }[] }>('POST', '/spaces/e2ephy/records/query', {
    of: 'physical/device',
    where: "self.device.name == 'srv-b'",
    context: `branch:${open.id}`,
  })).items[0];
  const joined = (await api.branchNamed('e2ephy', 'build'))!;
  return { rack: rack.id, rack2: rack2.id, moved: moved.id, added: added.id, switch: sw.id, prefix: prefix.id, branch: open.id, joined: joined.id };
}
