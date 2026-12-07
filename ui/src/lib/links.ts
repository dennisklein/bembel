// Links of the built-in pages. Each link keeps the context of the page.

import { ulidOf } from './api/ops';
import { router } from './router.svelte';

export const thingHref = (id: string): string => router.href(`/things/${ulidOf(id)}`);
export const spaceHref = (space: string): string => router.href(`/spaces/${space}`);
export const kindHref = (space: string, kind: string): string => router.href(`/spaces/${space}/kinds/${kind}`);
export const branchHref = (space: string, branch: string): string => router.href(`/spaces/${space}/branches/${branch}`);
export const changeSetHref = (cs: string): string => router.href(`/change-sets/${cs}`);
