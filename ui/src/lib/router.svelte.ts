// The routes of the built-in pages and the browser history.
// See `design/screens#built-in-pages`.

import { untrack } from 'svelte';
import { readAtOf, withReadAt, type ReadAt } from './context';

export type RouteName =
  | 'desk'
  | 'search'
  | 'find'
  | 'space'
  | 'kind'
  | 'branch'
  | 'words'
  | 'thing'
  | 'change-set'
  | 'screen'
  | 'me'
  | 'admin'
  | 'admin-teams'
  | 'admin-spaces'
  | 'admin-grants'
  | 'admin-exports'
  | 'not-found';

const ROUTES: [RouteName, string][] = [
  ['desk', '/'],
  ['search', '/search'],
  ['find', '/find'],
  ['space', '/spaces/:space'],
  ['kind', '/spaces/:space/kinds/:team/:name'],
  ['branch', '/spaces/:space/branches/:branch'],
  ['words', '/spaces/:space/words'],
  ['thing', '/things/:ulid'],
  ['change-set', '/change-sets/:cs'],
  ['screen', '/screens/:name'],
  ['me', '/me'],
  ['admin', '/admin'],
  ['admin-teams', '/admin/teams'],
  ['admin-spaces', '/admin/spaces'],
  ['admin-grants', '/admin/grants'],
  ['admin-exports', '/admin/exports'],
];

export interface Match {
  name: RouteName;
  params: Record<string, string>;
}

/** Finds the route of a path. */
export function match(pathname: string): Match {
  const parts = pathname.replace(/\/+$/, '').split('/').filter(Boolean);
  for (const [name, pattern] of ROUTES) {
    const want = pattern.split('/').filter(Boolean);
    if (want.length !== parts.length) continue;
    const params: Record<string, string> = {};
    let ok = true;
    for (let i = 0; i < want.length; i++) {
      if (want[i].startsWith(':')) {
        try {
          params[want[i].slice(1)] = decodeURIComponent(parts[i]);
        } catch {
          ok = false;
        }
      } else if (want[i] !== parts[i]) ok = false;
      if (!ok) break;
    }
    if (ok) return { name, params };
  }
  return { name: 'not-found', params: {} };
}

/** The screen parameters of a URL: `?p.<name>=`. */
export function screenParams(search: URLSearchParams): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [key, value] of search) {
    if (key.startsWith('p.') && key.length > 2) out[key.slice(2)] = value;
  }
  return out;
}

class Router {
  url = $state(new URL('http://localhost/'));
  /** Goes up with each navigation; pages reload on a change. */
  visit = $state(0);

  constructor() {
    if (typeof window !== 'undefined') {
      this.url = new URL(window.location.href);
      window.addEventListener('popstate', () => this.sync());
    }
  }

  get route(): Match {
    return match(this.url.pathname);
  }

  get readAt(): { readAt: ReadAt; invalid: boolean } {
    return readAtOf(this.url.searchParams);
  }

  private sync(): void {
    this.url = new URL(window.location.href);
    this.visit++;
  }

  /** Opens an app path. */
  navigate(href: string, options: { replace?: boolean } = {}): void {
    const url = new URL(href, window.location.href);
    if (url.origin !== window.location.origin) {
      window.location.assign(url.href);
      return;
    }
    if (options.replace) window.history.replaceState({}, '', url.href);
    else window.history.pushState({}, '', url.href);
    this.sync();
  }

  /** A link to an app path that keeps the context of the current URL. */
  href(path: string, extra: Record<string, string | undefined> = {}): string {
    const url = new URL(path, this.url.origin);
    const search = withReadAt(url.searchParams, this.readAt.readAt);
    for (const [key, value] of Object.entries(extra)) {
      if (value === undefined) search.delete(key);
      else search.set(key, value);
    }
    const query = search.toString();
    return url.pathname + (query ? `?${query}` : '');
  }

  /** The current path with another context. */
  withContext(readAt: ReadAt): string {
    const query = withReadAt(this.url.searchParams, readAt).toString();
    return this.url.pathname + (query ? `?${query}` : '');
  }
}

export const router = new Router();

/** Sends same-origin link clicks to the router. */
export function interceptLinks(event: MouseEvent): void {
  if (event.defaultPrevented || event.button !== 0) return;
  if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
  const anchor = (event.target as Element | null)?.closest?.('a');
  if (!anchor || !anchor.href || anchor.target || anchor.hasAttribute('download')) return;
  if (anchor.dataset.reload !== undefined) return;
  const url = new URL(anchor.href);
  if (url.origin !== window.location.origin) return;
  if (url.pathname.startsWith('/v1/') || url.pathname.startsWith('/auth/')) return;
  // A link to a part of the same page, such as the skip link, stays native.
  if (url.hash && url.pathname === window.location.pathname && url.search === window.location.search) return;
  event.preventDefault();
  router.navigate(url.pathname + url.search + url.hash);
}

/**
 * The parameters of the current route, read once. A navigation mounts the
 * page again, so a page reads them at start.
 */
export function routeParams(): Record<string, string> {
  return untrack(() => ({ ...router.route.params }));
}
