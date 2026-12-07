// The operations that the built-in pages call. Each function is one entry of
// the operation registry. See `reference/api`.

import { client, newKey, unwrap, unwrapTagged, type Schemas } from './client';

export type Record = Schemas['Record'];
export type Thing = Schemas['Thing'];
export type Space = Schemas['Space'];
export type Team = Schemas['Team'];
export type Grant = Schemas['Grant'];
export type Me = Schemas['Me'];
export type Word = Schemas['Word'];
export type WordUse = Schemas['WordUse'];
export type Declaration = Schemas['Declaration'];
export type FieldDef = Schemas['FieldDef'];
export type Branch = Schemas['Branch'];
export type ChangeSet = Schemas['ChangeSet'];
export type Hold = Schemas['Hold'];
export type Finding = Schemas['Finding'];
export type FindingKey = Schemas['FindingKey'];
export type Task = Schemas['Task'];
export type Forecast = Schemas['Forecast'];
export type Conflict = Schemas['Conflict'];
export type Evidence = Schemas['Evidence'];
export type DiffItem = Schemas['DiffItem'];
export type RecordDiff = Schemas['RecordDiff'];
export type WordDiff = Schemas['WordDiff'];
export type ProfileGap = Schemas['ProfileGap'];
export type Backlink = Schemas['Backlink'];
export type CloudEvent = Schemas['CloudEvent'];
export type Command = Schemas['Command'];
export type CommandResult = Schemas['CommandResult'];
export type Screen = Schemas['Screen'];
export type ScreenDecl = Schemas['ScreenDecl'];
export type Panel = Schemas['Panel'];
export type SearchHit = Schemas['SearchHit'];
export type Observation = Schemas['ObservationEntry'];
export type ObservationList = Schemas['ObservationList'];
export type ExportTarget = Schemas['Target'];
export type ExportBuild = Schemas['Build'];
export type Token = Schemas['TokenInfo'];
export type Agent = Schemas['Agent'];
export type Permission = Schemas['Permission'];
export type RecordQuery = Schemas['RecordQuery'];
export type JoinResult = Schemas['JoinResult'];
export type Approval = Schemas['Approval'];

/** The read parameters of a context. */
export interface ReadParams {
  context?: string;
  as_of?: string;
}

/** The bare ULID of a thing id. Paths use it. */
export function ulidOf(thing: string): string {
  return thing.slice(thing.lastIndexOf('/') + 1);
}

function wordPath(name: string): { team: string; name: string } {
  const [team, short] = name.split('/');
  return { team, name: short };
}

/** Reads all pages of a list. It stops after `limit` items. */
async function all<T>(
  read: (token: string | undefined) => Promise<{ items: T[]; next_page_token: string | null }>,
  limit = 5000,
): Promise<T[]> {
  const items: T[] = [];
  let token: string | undefined;
  do {
    const page = await read(token);
    items.push(...page.items);
    token = page.next_page_token ?? undefined;
  } while (token && items.length < limit);
  return items;
}

export const api = {
  me: () => unwrap(client.GET('/me')),
  permissions: (space?: string) =>
    unwrap(client.GET('/me/permissions', { params: { query: space ? { space } : {} } })),

  spaces: async () => (await unwrap(client.GET('/spaces'))).items,
  space: (space: string) => unwrap(client.GET('/spaces/{space}', { params: { path: { space } } })),
  createSpace: (body: { name: string; title: string; kind: 'native' | 'foreign'; owner_team: string; packs?: string[] }) =>
    unwrap(client.POST('/spaces', { body, params: { header: { 'Idempotency-Key': newKey() } } })),

  teams: async () => (await unwrap(client.GET('/teams'))).items,
  createTeam: (body: { handle: string; oidc_group: string; title: string }) =>
    unwrap(client.POST('/teams', { body, params: { header: { 'Idempotency-Key': newKey() } } })),

  grants: async (query: { space?: string } = {}) =>
    (await unwrap(client.GET('/grants', { params: { query } }))).items,
  createGrant: (body: { subject: string; role: Schemas['Role']; space: string | null; expires_at?: string }) =>
    unwrap(client.POST('/grants', { body, params: { header: { 'Idempotency-Key': newKey() } } })),
  deleteGrant: (grant: string) => unwrap(client.DELETE('/grants/{grant}', { params: { path: { grant } } })),

  exports: async (space: string) =>
    (await unwrap(client.GET('/spaces/{space}/exports', { params: { path: { space } } }))).items,
  exportBuilds: (space: string, target: string) =>
    unwrap(
      client.GET('/spaces/{space}/exports/{target}/builds', {
        params: { path: { space, target }, query: { page_size: 10 } },
      }),
    ),
  buildExport: (space: string, target: string) =>
    unwrap(
      client.POST('/spaces/{space}/exports/{target}/build', {
        params: { path: { space, target }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),

  tasks: (space: string, query: { state?: 'open' | 'done' | 'dismissed'; team?: string } = {}) =>
    unwrap(client.GET('/spaces/{space}/tasks', { params: { path: { space }, query } })),

  branches: (space: string, query: { state?: Branch['state']; author?: 'me' } = {}) =>
    all((page_token) =>
      unwrap(client.GET('/spaces/{space}/branches', { params: { path: { space }, query: { ...query, page_token } } })),
    ),
  branch: (space: string, branch: string) =>
    unwrap(client.GET('/spaces/{space}/branches/{branch}', { params: { path: { space, branch } } })),
  branchById: (branch: string) => unwrap(client.GET('/branches/{branch}', { params: { path: { branch } } })),
  createBranch: (space: string, body: { name: string; visibility?: 'space' | 'private'; change_set?: string }) =>
    unwrap(
      client.POST('/spaces/{space}/branches', {
        body,
        params: { path: { space }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),
  diff: (space: string, branch: string) =>
    all((page_token) =>
      unwrap(
        client.GET('/spaces/{space}/branches/{branch}/diff', {
          params: { path: { space, branch }, query: { page_token } },
        }),
      ),
    ),
  forecast: (space: string, branch: string) =>
    unwrap(client.POST('/spaces/{space}/branches/{branch}/forecast', { params: { path: { space, branch } } })),
  requestReview: (space: string, branch: string, note?: string) =>
    unwrap(
      client.POST('/spaces/{space}/branches/{branch}/request-review', {
        body: note ? { note } : {},
        params: { path: { space, branch }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),
  approve: (space: string, branch: string, body: { forecast_hash: string; accept: FindingKey[]; note?: string }) =>
    unwrap(
      client.POST('/spaces/{space}/branches/{branch}/approve', {
        body,
        params: { path: { space, branch }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),
  reject: (space: string, branch: string, reason: string) =>
    unwrap(
      client.POST('/spaces/{space}/branches/{branch}/reject', {
        body: { reason },
        params: { path: { space, branch }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),
  join: (space: string, branch: string, forecast_hash: string) =>
    unwrap(
      client.POST('/spaces/{space}/branches/{branch}/join', {
        body: { forecast_hash },
        params: { path: { space, branch }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),
  evidence: async (space: string, branch: string) =>
    (
      await unwrap(
        client.GET('/spaces/{space}/branches/{branch}/evidence', { params: { path: { space, branch } } }),
      )
    ).items,
  addEvidence: (space: string, branch: string, body: { title: string; media: Evidence['media']; body: string }) =>
    unwrap(
      client.POST('/spaces/{space}/branches/{branch}/evidence', {
        body,
        params: { path: { space, branch }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),

  changeSets: (state?: ChangeSet['state']) =>
    unwrap(client.GET('/change-sets', { params: { query: state ? { state } : {} } })),
  changeSet: (cs: string) => unwrap(client.GET('/change-sets/{cs}', { params: { path: { cs } } })),
  createChangeSet: (body: { title: string; spaces?: string[]; branches?: string[] }) =>
    unwrap(client.POST('/change-sets', { body, params: { header: { 'Idempotency-Key': newKey() } } })),
  addSpace: (cs: string, space: string) =>
    unwrap(
      client.POST('/change-sets/{cs}/branches', {
        body: { space },
        params: { path: { cs }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),
  holds: (space: string, query: { change_set?: string; state?: Hold['state'] } = {}) =>
    all((page_token) =>
      unwrap(client.GET('/spaces/{space}/holds', { params: { path: { space }, query: { ...query, page_token } } })),
    ),

  search: (q: string, page_token?: string, scope: { spaces?: string; page_size?: number } = {}) =>
    unwrap(client.GET('/search', { params: { query: { q, page_token, ...scope } } })),
  lookup: (key: string) => unwrap(client.GET('/things', { params: { query: { key } } })),
  thing: (thing: string) => unwrap(client.GET('/things/{thing}', { params: { path: { thing: ulidOf(thing) } } })),

  words: (space: string, query: { context?: string; type?: Word['type'] } = {}) =>
    all((page_token) =>
      unwrap(client.GET('/spaces/{space}/words', { params: { path: { space }, query: { ...query, page_token } } })),
    ),
  word: (space: string, name: string, context?: string) =>
    unwrap(
      client.GET('/spaces/{space}/words/{team}/{name}', {
        params: { path: { space, ...wordPath(name) }, query: context ? { context } : {} },
      }),
    ),
  wordUse: (space: string, name: string) =>
    unwrap(client.GET('/spaces/{space}/words/{team}/{name}/use', { params: { path: { space, ...wordPath(name) } } })),

  findings: (space: string, query: { branch?: string; level?: Finding['level']; thing?: string } = {}) =>
    unwrap(client.GET('/spaces/{space}/findings', { params: { path: { space }, query } })),

  record: (space: string, thing: string, read: ReadParams = {}, fields?: string[]) =>
    unwrap(
      client.GET('/spaces/{space}/records/{thing}', {
        params: { path: { space, thing: ulidOf(thing) }, query: { ...read, ...(fields?.length ? { fields } : {}) } },
      }),
    ),
  query: (space: string, body: RecordQuery) =>
    unwrap(client.POST('/spaces/{space}/records/query', { params: { path: { space } }, body })),
  queryAll: (space: string, body: RecordQuery, limit = 2000) =>
    all(
      (page_token) =>
        unwrap(
          client.POST('/spaces/{space}/records/query', { params: { path: { space } }, body: { ...body, page_token } }),
        ),
      limit,
    ),
  history: (space: string, thing: string) =>
    unwrap(
      client.GET('/spaces/{space}/records/{thing}/history', {
        params: { path: { space, thing: ulidOf(thing) }, query: { page_size: 50 } },
      }),
    ),
  backlinks: (space: string, thing: string) =>
    unwrap(
      client.GET('/spaces/{space}/records/{thing}/backlinks', {
        params: { path: { space, thing: ulidOf(thing) } },
      }),
    ),
  profileGap: (space: string, thing: string, profile: string, context?: string) =>
    unwrap(
      client.GET('/spaces/{space}/records/{thing}/profiles/{profile}', {
        params: { path: { space, thing: ulidOf(thing), profile }, query: context ? { context } : {} },
      }),
    ),
  observations: (space: string, thing: string) =>
    unwrap(
      client.GET('/spaces/{space}/records/{thing}/observations', {
        params: { path: { space, thing: ulidOf(thing) } },
      }),
    ),

  submit: (space: string, branch: string, commands: Command[]) =>
    unwrap(
      client.POST('/spaces/{space}/branches/{branch}/commands', {
        body: { commands },
        params: { path: { space, branch }, header: { 'Idempotency-Key': newKey() } },
      }),
    ),

  screens: () => unwrap(client.GET('/screens')),
  screen: (name: string) => unwrapTagged(client.GET('/screens/{name}', { params: { path: { name } } })),
  putScreen: (name: string, body: ScreenDecl, etag?: string | null) =>
    unwrap(
      client.PUT('/screens/{name}', {
        body,
        params: {
          path: { name },
          header: { 'Idempotency-Key': newKey(), ...(etag ? { 'If-Match': etag } : {}) },
        },
      }),
    ),

  tokens: async () => (await unwrap(client.GET('/tokens'))).items,
  agents: async () => (await unwrap(client.GET('/agents'))).items,
};
