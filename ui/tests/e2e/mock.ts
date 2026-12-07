// A mocked Bembel API for the browser tests. It answers the calls of the
// built-in pages from the fixture landscape, applies commands to its
// records and records each write.

import type { Page, Route } from '@playwright/test';
import type { components } from '../../src/lib/api/schema';
import * as fx from '../fixtures';

type S = components['schemas'];
type Json = unknown;

export interface Write {
  method: string;
  path: string;
  body: Json;
  headers: { [name: string]: string };
}

export interface MockOptions {
  /** `GET /me` answers 401. */
  signedOut?: boolean;
  /** The person reads no space. */
  noSpaces?: boolean;
  /** Landscape admin with only system spaces: the first-admin page. */
  firstAdmin?: boolean;
  /** Permissions per space; the key `''` is the landscape. */
  permissions?: { [space: string]: S['Permission'][] };
}

const page = <T>(items: T[]) => ({ items, next_page_token: null });

export class MockApi {
  records = fx.records();
  branches = structuredClone(fx.branches);
  changeSets: S['ChangeSet'][] = [structuredClone(fx.changeSet)];
  spaces = structuredClone(fx.spaces);
  teams = structuredClone(fx.teams);
  grants = structuredClone(fx.grants);
  screens: { [name: string]: S['Screen'] } = { [fx.screen.name]: structuredClone(fx.screen) };
  writes: Write[] = [];
  batches: { space: string; branch: string; commands: S['Command'][] }[] = [];
  joined: string[] = [];
  approved: { branch: string; body: Json }[] = [];
  /** The diff of each branch against main. */
  diffs: { [branch: string]: S['DiffItem'][] } = { [fx.ids.review]: structuredClone(fx.diff) };
  /** The paths of all calls, for checks of what a page reads. */
  calls: string[] = [];
  private next = 600;

  constructor(private options: MockOptions = {}) {
    if (options.noSpaces) this.spaces = [];
    if (options.firstAdmin) {
      this.spaces = [{ ...this.spaces[0], name: 'landscape', title: 'Landscape', kind: 'system', owner_team: 'admins' }];
    }
  }

  async install(page: Page): Promise<void> {
    await page.route('**/v1/**', (route) => this.handle(route));
  }

  private permissionsOf(space: string): S['Permission'][] {
    const table = this.options.permissions ?? (this.options.firstAdmin ? { '': ['landscape.admin', 'space.admin'] } : fx.permissions);
    return table[space] ?? [];
  }

  private async handle(route: Route): Promise<void> {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.replace(/^\/v1/, '');
    const method = request.method();
    this.calls.push(`${method} ${path}`);
    let body: Json = undefined;
    if (method !== 'GET' && method !== 'DELETE') {
      try {
        body = request.postDataJSON();
      } catch {
        body = undefined;
      }
      this.writes.push({ method, path, body, headers: await request.allHeaders() });
    }
    try {
      const answer = this.answer(method, path, url.searchParams, body as never);
      if (answer === null) return route.fulfill({ status: 204 });
      const [status, data, headers] = answer;
      await route.fulfill({ status, contentType: status >= 400 ? 'application/problem+json' : 'application/json', body: JSON.stringify(data), headers });
    } catch (error) {
      await route.fulfill({
        status: 500,
        contentType: 'application/problem+json',
        body: JSON.stringify({ type: 'about:blank', code: 'internal', title: String(error), status: 500 }),
      });
    }
  }

  private problem(status: number, code: string, title: string): [number, Json] {
    return [status, { type: `https://bembel.example.org/problems/${code}`, code, title, status }];
  }

  /** The home record of a thing. */
  private recordOf(id: string): S['Record'] | undefined {
    return this.records.find((r) => r.is_home && (r.id === id || r.id.endsWith(`/${id}`)));
  }

  private thingOf(r: S['Record']): S['Thing'] {
    // The spaces that hold a record of the thing on main, home first.
    const spaces = this.records
      .filter((x) => x.id === r.id && x.space !== r.space)
      .map((x) => x.space)
      .sort();
    return {
      id: r.id,
      home_space: r.space,
      kind: r.kind,
      keys: {},
      state: r.sketch ? 'proposed' : 'active',
      spaces: r.sketch ? [] : [r.space, ...spaces],
    };
  }

  private branchOf(id: string): S['Branch'] | undefined {
    return this.branches.find((b) => b.id === id);
  }

  /** The few CEL forms that the pages send. */
  private matches(r: S['Record'], where: string | undefined, params: { [k: string]: Json }): boolean {
    if (!where) return true;
    return where.split('||').some((part) => {
      const m = /^\s*self\.(?:([a-z-]+)\.([a-z-]+)|id)\s*(==|in)\s*params\.([a-z_]+)\s*$/.exec(part);
      if (!m) throw new Error(`The mock cannot read the filter ${where}`);
      const [, alias, field, op, name] = m;
      const value = alias ? Object.entries(r.values).find(([k]) => k.endsWith(`/${alias}.${field}`))?.[1] : r.id;
      const want = params[name];
      return op === '==' ? value === want : Array.isArray(want) && want.includes(value);
    });
  }

  private apply(space: string, branch: string, commands: S['Command'][]): S['CommandResult'] {
    const created: string[] = [];
    const ref = (id: string) => (id.startsWith('$') ? created[Number(id.slice(1))] : id);
    for (const c of commands) {
      switch (c.op) {
        case 'record.update': {
          const r = this.recordOf(ref(c.thing))!;
          Object.assign(r.values, c.set ?? {});
          for (const p of c.unset ?? []) delete r.values[p];
          r.seq++;
          break;
        }
        case 'record.set-state':
          this.recordOf(ref(c.thing))!.state = c.state;
          break;
        case 'record.create': {
          const kind = c.kind!.replace(/@\d+$/, '').replace(/^[a-z-]+:/, '');
          const id = fx.thing(space, kind.split('/')[1], this.next++);
          this.records.push({ id, space, kind, sketch: !!c.sketch, seq: 1, is_home: true, values: { ...(c.set ?? {}) }, estimates: [], allowed: [], denied: [] });
          created.push(id);
          break;
        }
        case 'pool.allocate': {
          const r = this.recordOf(ref(c.holder))!;
          const [rack, face] = c.pool.split('#');
          r.values['physical/device.rack'] = rack;
          r.values['physical/device.mount'] = 'rack';
          r.values['physical/device.position'] = c.span;
          if (r.values['physical/device.full-depth'] === false) r.values['physical/device.face'] = face;
          r.seq++;
          break;
        }
        case 'pool.release': {
          const r = this.recordOf(ref(c.holder))!;
          delete r.values['physical/device.position'];
          r.seq++;
          break;
        }
        case 'edge.connect': {
          const id = fx.thing(space, 'cable', this.next++);
          this.records.push({
            id,
            space,
            kind: 'physical/cable',
            sketch: false,
            seq: 1,
            is_home: true,
            values: { 'physical/cable.a': ref(c.a), 'physical/cable.b': ref(c.b), ...(c.set ?? {}) },
            estimates: [],
            allowed: [],
            denied: [],
            state: 'planned',
          });
          created.push(id);
          break;
        }
        case 'edge.disconnect':
          this.records = this.records.filter((r) => r.id !== ref(c.edge));
          break;
        default:
          break;
      }
    }
    this.batches.push({ space, branch, commands });
    return fx.commandResult(commands.length);
  }

  private answer(
    method: string,
    path: string,
    q: URLSearchParams,
    body: never,
  ): [number, Json, { [k: string]: string }?] | null {
    const parts = path.split('/').filter(Boolean).map(decodeURIComponent);
    const is = (pattern: string) => {
      const want = pattern.split('/').filter(Boolean);
      return want.length === parts.length && want.every((w, i) => w.startsWith(':') || w === parts[i]);
    };
    const get = method === 'GET';
    const post = method === 'POST';

    if (this.options.signedOut) return this.problem(401, 'auth.required', 'Sign in');

    if (get && is('/me')) return [200, fx.me];
    if (get && is('/me/permissions')) {
      const space = q.get('space') ?? '';
      return [200, { space: space || null, permissions: this.permissionsOf(space) }];
    }
    if (get && is('/spaces')) return [200, page(this.spaces)];
    if (post && is('/spaces')) {
      const b = body as { name: string; title: string; kind: 'native'; owner_team: string };
      const settings: S['SpaceSettings'] = { join_policy: 'owner', direct_main: [], profile_gates: [], languages: [], chat: true };
      const space: S['Space'] = { ...b, packs: [], settings, words_version: 0, last_seq: 0 };
      this.spaces.push(space);
      return [201, space];
    }
    if (get && is('/spaces/:s')) {
      const s = this.spaces.find((x) => x.name === parts[1]);
      return s ? [200, s] : this.problem(404, 'not-found', 'No such space');
    }
    if (get && is('/teams')) return [200, page(this.teams)];
    if (post && is('/teams')) {
      this.teams.push(body);
      return [201, body];
    }
    if (get && is('/grants')) return [200, page(this.grants)];
    if (post && is('/grants')) {
      const g = { id: `grant_${this.next++}`, ...(body as object) } as S['Grant'];
      this.grants.push(g);
      return [201, g];
    }
    if (method === 'DELETE' && is('/grants/:g')) {
      this.grants = this.grants.filter((g) => g.id !== parts[1]);
      return null;
    }
    if (get && is('/tokens')) return [200, page([])];
    if (get && is('/agents')) return [200, page([])];
    if (get && is('/screens')) return [200, Object.values(this.screens)];
    if (get && is('/screens/:n')) {
      const s = this.screens[parts[1]];
      return s ? [200, s, { ETag: `"${s.revision}"` }] : this.problem(404, 'not-found', 'No such screen');
    }
    if (method === 'PUT' && is('/screens/:n')) {
      const decl = body as S['ScreenDecl'];
      const s: S['Screen'] = { id: `scr_${fx.ulid(this.next++)}`, name: parts[1], owner: fx.ME, reach: 'me', revision: 1, declaration: decl as S['Screen']['declaration'] };
      this.screens[parts[1]] = s;
      return [200, s];
    }
    if (get && is('/search')) {
      const needle = (q.get('q') ?? '').toLowerCase();
      const hits: S['SearchHit'][] = this.records
        .map((r) => ({ r, name: Object.entries(r.values).find(([k]) => /\.(name|label)$/.test(k))?.[1] }))
        .filter(({ name }) => typeof name === 'string' && name.toLowerCase().includes(needle))
        .map(({ r, name }) => ({ thing: r.id, space: r.space, kind: r.kind, matches: [{ field: 'name', value: String(name) }] }));
      return [200, page(hits)];
    }
    if (get && is('/things')) {
      const key = (q.get('key') ?? '').split(':').slice(1).join(':');
      const r = this.records.find((x) => Object.values(x.values).includes(key));
      return [200, r ? [this.thingOf(r)] : []];
    }
    if (get && is('/things/:t')) {
      const r = this.recordOf(parts[1]);
      return r ? [200, this.thingOf(r)] : this.problem(404, 'not-found', 'No such thing');
    }
    if (get && is('/branches/:b')) {
      const b = this.branchOf(parts[1]);
      return b ? [200, b] : this.problem(404, 'not-found', 'No such branch');
    }
    if (get && is('/change-sets')) return [200, page(this.changeSets.filter((c) => !q.get('state') || c.state === q.get('state')))];
    if (post && is('/change-sets')) {
      const b = body as { title: string; spaces?: string[]; branches?: string[] };
      const id = `cs_${fx.ulid(this.next++)}`;
      const own = (b.branches ?? []).map((x) => this.branchOf(x)!).filter(Boolean);
      const fresh = (b.spaces ?? []).map((space) => this.newBranch(space, `cs-${space}`, id));
      for (const br of own) br.change_set = id;
      const set: S['ChangeSet'] = { id, title: b.title, author: fx.ME, state: 'open', branches: [...own, ...fresh], holds: [] };
      this.changeSets.push(set);
      return [201, set];
    }
    if (get && is('/change-sets/:c')) {
      const c = this.changeSets.find((x) => x.id === parts[1]);
      return c ? [200, c] : this.problem(404, 'not-found', 'No such change set');
    }
    if (post && is('/change-sets/:c/branches')) {
      const c = this.changeSets.find((x) => x.id === parts[1])!;
      const br = this.newBranch((body as { space: string }).space, `cs-${(body as { space: string }).space}`, c.id);
      c.branches.push(br);
      return [201, br];
    }

    if (parts[0] === 'spaces' && parts.length >= 3) {
      const space = parts[1];
      if (get && is('/spaces/:s/words')) {
        const type = q.get('type');
        return [200, page(fx.words(space).filter((w) => !type || w.type === type))];
      }
      if (get && is('/spaces/:s/words/:t/:n')) {
        const w = fx.words(space).find((x) => x.name === `${parts[3]}/${parts[4]}`);
        return w ? [200, w] : this.problem(404, 'not-found', 'No such word');
      }
      if (get && is('/spaces/:s/words/:t/:n/use')) {
        const use = fx.uses[`${parts[3]}/${parts[4]}`];
        return use ? [200, use] : [200, { records: 0, applicable: 0, fill_rate: 0, rules: [], screens: 0 }];
      }
      if (post && is('/spaces/:s/records/query')) {
        const b = body as S['RecordQuery'];
        const kind = b.of.replace(/@\d+$/, '').replace(/^[a-z-]+:/, '');
        // A branch context leaves out the records that its diff removes.
        const branch = /^branch:(.+)$/.exec(b.context ?? '')?.[1];
        const removed = new Set((this.diffs[branch ?? ''] ?? []).filter((d) => 'thing' in d && !d.ours).map((d) => ('thing' in d ? d.thing : '')));
        const items = this.records.filter(
          (r) => r.space === space && r.kind === kind && !removed.has(r.id) && this.matches(r, b.where ?? undefined, b.params ?? {}),
        );
        return [200, page(structuredClone(items))];
      }
      if (get && is('/spaces/:s/records/:t')) {
        // A thing has at most one record in each space: the home or a facet.
        const r = this.records.find((x) => x.space === space && (x.id === parts[3] || x.id.endsWith(`/${parts[3]}`)));
        if (!r) return this.problem(404, 'not-found', 'No such record');
        return [200, structuredClone(r)];
      }
      if (get && is('/spaces/:s/records/:t/history')) return [200, { items: fx.history, next_after: 8 }];
      if (get && is('/spaces/:s/records/:t/backlinks')) {
        const id = this.recordOf(parts[3])?.id;
        const items = this.records
          .flatMap((r) => Object.entries(r.values).filter(([, v]) => v === id).map(([k]) => ({ space: r.space, thing: r.id, field: k })));
        return [200, page(items)];
      }
      if (get && is('/spaces/:s/records/:t/profiles/:p')) {
        const r = this.recordOf(parts[3])!;
        const missing = r.values['physical/device.serial'] ? [] : ['physical/device.serial'];
        return [200, { profile: parts[5], passes: !missing.length && !r.sketch, missing, failing: [], sketch: r.sketch, estimates: r.estimates }];
      }
      if (get && is('/spaces/:s/records/:t/observations')) {
        const r = this.recordOf(parts[3]);
        const latest = Object.entries(r?.observed ?? {}).flatMap(([field, list]) =>
          list.map((o) => ({ field, source: o.source, value: o.value, as_of: o.as_of, effective: true })),
        );
        return [200, { latest, raw: latest }];
      }
      if (get && is('/spaces/:s/findings')) {
        const thing = q.get('thing');
        return [200, page(fx.findings.filter((f) => !thing || f.thing === thing))];
      }
      if (get && is('/spaces/:s/tasks')) return [200, page([])];
      if (get && is('/spaces/:s/holds')) return [200, page(fx.holds.filter((h) => h.space === space))];
      if (get && is('/spaces/:s/exports')) return [200, page(space === 'phy' ? fx.exportTargets : [])];
      if (get && is('/spaces/:s/exports/:t/builds')) return [200, page(fx.exportBuilds)];
      if (post && is('/spaces/:s/exports/:t/build')) return [202, { id: 'op_1', state: 'running' }];
      if (get && is('/spaces/:s/branches')) {
        const state = q.get('state');
        const mine = q.get('author') === 'me';
        return [200, page(this.branches.filter((b) => b.space === space && (!state || b.state === state) && (!mine || b.author === fx.ME)))];
      }
      if (post && is('/spaces/:s/branches')) {
        const b = body as { name: string; visibility?: 'space' | 'private' };
        return [201, this.newBranch(space, b.name, undefined, b.visibility)];
      }
      const branch = parts[3] ? this.branchOf(parts[3]) : undefined;
      if (parts[2] === 'branches' && !branch && parts[3] !== 'main') return this.problem(404, 'not-found', 'No such branch');
      if (get && is('/spaces/:s/branches/:b')) return [200, branch];
      if (get && is('/spaces/:s/branches/:b/diff')) return [200, page(this.diffs[branch!.id] ?? [])];
      if (get && is('/spaces/:s/branches/:b/evidence')) return [200, page([])];
      if (post && is('/spaces/:s/branches/:b/evidence')) {
        const b = body as { title: string; media: S['Evidence']['media']; body: string };
        return [201, { id: `ev_${fx.ulid(this.next++)}`, branch: branch!.id, author: fx.ME, at: fx.NOW, ...b }];
      }
      if (post && is('/spaces/:s/branches/:b/forecast')) {
        return [200, branch!.id === fx.ids.review ? fx.forecast : { ...fx.forecast, branch: branch!.id, result: { ...fx.forecast.result, findings: { new: [], cleared: [] } } }];
      }
      if (post && is('/spaces/:s/branches/:b/request-review')) {
        branch!.state = 'review';
        return [200, branch];
      }
      if (post && is('/spaces/:s/branches/:b/approve')) {
        const b = body as { forecast_hash: string; accept: S['FindingKey'][] };
        if (b.forecast_hash !== fx.forecast.hash) return this.problem(409, 'join.stale', 'The forecast is stale');
        this.approved.push({ branch: branch!.id, body: b });
        branch!.state = 'approved';
        return [200, { branch: branch!.id, forecast_hash: b.forecast_hash, approver: fx.ME, accepted: b.accept, at: fx.NOW }];
      }
      if (post && is('/spaces/:s/branches/:b/reject')) {
        branch!.state = 'open';
        return [200, branch];
      }
      if (post && is('/spaces/:s/branches/:b/join')) {
        this.joined.push(branch!.id);
        branch!.state = 'joined';
        branch!.joined_seq = 130;
        return [200, { branch: branch!.id, first_seq: 121, last_seq: 130, words_version: 3 }];
      }
      if (post && is('/spaces/:s/branches/:b/commands')) {
        if (parts[3] === 'main') return this.problem(403, 'main.write', 'Main takes no direct edits');
        return [200, this.apply(space, parts[3], (body as S['CommandBatch']).commands)];
      }
    }
    return this.problem(404, 'not-found', `The mock has no answer for ${method} ${path}`);
  }

  private newBranch(space: string, name: string, changeSet?: string, visibility: 'space' | 'private' = 'space'): S['Branch'] {
    const b: S['Branch'] = {
      id: `br_${fx.ulid(this.next++)}`,
      space,
      name,
      is_main: false,
      author: fx.ME,
      visibility,
      state: 'open',
      opened_seq: 120,
      ...(changeSet ? { change_set: changeSet } : {}),
    };
    this.branches.push(b);
    return b;
  }
}
