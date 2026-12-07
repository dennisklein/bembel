// The person of the session: handle, teams, grants, permissions per space,
// the CSRF value and the idle timer. See `design/access#login`.

import { ApiProblem, onAnswer, setCsrf } from './api/client';
import { api, type Me, type Permission, type Space } from './api/ops';

/** Milliseconds of an ISO 8601 duration such as `PT8H`. */
export function durationMs(text: string | undefined | null): number | null {
  if (!text) return null;
  const m = /^P(?:(\d+)D)?(?:T(?:(\d+)H)?(?:(\d+)M)?(?:(\d+(?:\.\d+)?)S)?)?$/.exec(text);
  if (!m || text === 'P' || text.endsWith('T')) return null;
  const [, d, h, min, s] = m;
  return ((+(d ?? 0) * 24 + +(h ?? 0)) * 60 + +(min ?? 0)) * 60_000 + Math.round(+(s ?? 0) * 1000);
}

export const IDLE_DEFAULT_MS = 8 * 3600_000;
export const WARN_BEFORE_MS = 2 * 60_000;

/**
 * Tracks when the session ends: after the idle time without a call, or at
 * the total end. Each answer of the server counts as activity.
 */
export class IdleWatch {
  idleMs: number;
  totalEnd: number | null;
  lastActivity: number;

  constructor(options: { idleMs?: number | null; totalEnd?: number | null; now: number }) {
    this.idleMs = options.idleMs ?? IDLE_DEFAULT_MS;
    this.totalEnd = options.totalEnd ?? null;
    this.lastActivity = options.now;
  }

  touch(now: number): void {
    this.lastActivity = now;
  }

  /** The time when the session ends. */
  end(): number {
    const idle = this.lastActivity + this.idleMs;
    return this.totalEnd === null ? idle : Math.min(idle, this.totalEnd);
  }

  /** `ok`, `warn` in the last 2 minutes, or `ended`. */
  state(now: number): 'ok' | 'warn' | 'ended' {
    const end = this.end();
    if (now >= end) return 'ended';
    if (now >= end - WARN_BEFORE_MS) return 'warn';
    return 'ok';
  }
}

/** The login path with the page to come back to. */
export function loginHref(path: string): string {
  return `/auth/login?return_to=${encodeURIComponent(path)}`;
}

class Session {
  me = $state<Me | null>(null);
  spaces = $state<Space[]>([]);
  problem = $state<ApiProblem | null>(null);
  loaded = $state(false);
  idle = $state<'ok' | 'warn' | 'ended'>('ok');
  /** Permissions per space; the key `''` holds the landscape. */
  permissions = $state<Record<string, Permission[]>>({});
  private watch: IdleWatch | null = null;
  private timer: ReturnType<typeof setInterval> | null = null;
  private pending = new Map<string, Promise<Permission[]>>();

  async load(): Promise<void> {
    try {
      const me = await api.me();
      this.me = me;
      setCsrf(me.csrf ?? undefined);
      this.spaces = await api.spaces();
      this.startWatch(me);
      await this.loadPermissions('');
    } catch (error) {
      this.problem = error instanceof ApiProblem ? error : null;
      if (!(error instanceof ApiProblem)) throw error;
    } finally {
      this.loaded = true;
    }
  }

  async reloadSpaces(): Promise<void> {
    this.spaces = await api.spaces();
  }

  private startWatch(me: Me): void {
    const now = Date.now();
    const total = me.session?.expires_at ? Date.parse(me.session.expires_at) : null;
    let idleMs = durationMs(me.session?.idle_timeout);
    if (idleMs === null && me.session?.idle_expires_at) {
      idleMs = Date.parse(me.session.idle_expires_at) - now;
    }
    this.watch = new IdleWatch({ idleMs, totalEnd: total, now });
    onAnswer((status) => {
      if (status === 401) this.idle = 'ended';
      else if (status < 500) this.watch?.touch(Date.now());
    });
    if (typeof window !== 'undefined') {
      this.timer ??= setInterval(() => this.tick(), 15_000);
    }
  }

  tick(now = Date.now()): void {
    if (!this.watch || this.idle === 'ended') return;
    this.idle = this.watch.state(now);
  }

  /** Keeps the session: one call counts as activity. */
  async stay(): Promise<void> {
    await api.me();
    this.watch?.touch(Date.now());
    this.idle = 'ok';
  }

  /** Loads the permissions of a space once. */
  loadPermissions(space: string): Promise<Permission[]> {
    let pending = this.pending.get(space);
    if (!pending) {
      pending = api
        .permissions(space || undefined)
        .then((p) => p.permissions)
        .catch(() => [] as Permission[]);
      pending.then((list) => (this.permissions = { ...this.permissions, [space]: list }));
      this.pending.set(space, pending);
    }
    return pending;
  }

  can(space: string, permission: Permission): boolean {
    return (this.permissions[space] ?? []).includes(permission);
  }

  ownerTeam(space: string): string | undefined {
    return this.spaces.find((s) => s.name === space)?.owner_team;
  }

  get isLandscapeAdmin(): boolean {
    return this.can('', 'landscape.admin');
  }

  get readableSpaces(): Space[] {
    return this.spaces;
  }
}

export const session = new Session();
