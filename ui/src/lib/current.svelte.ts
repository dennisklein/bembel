// The context of the current URL with the branch or change set it names.
// See `design/screens#context`.

import { ApiProblem } from './api/client';
import { api, type Branch, type ChangeSet, type DiffItem } from './api/ops';
import {
  isFinal,
  MAIN,
  staleContextNotice,
  type BranchInfo,
  type ChangeSetInfo,
  type ContextInfo,
  type ReadAt,
} from './context';
import { router } from './router.svelte';
import { session } from './session.svelte';

/** The space of each branch id that the page has seen. A branch id alone does not name its space. */
const KNOWN_KEY = 'bembel.branch-spaces';

function knownSpaces(): { [branch: string]: string } {
  try {
    return JSON.parse(sessionStorage.getItem(KNOWN_KEY) ?? '{}');
  } catch {
    return {};
  }
}

/** Keeps the space of a branch for the next context lookup. */
export function rememberBranch(branch: { id: string; space: string }): void {
  try {
    const known = knownSpaces();
    if (known[branch.id] === branch.space) return;
    sessionStorage.setItem(KNOWN_KEY, JSON.stringify({ ...known, [branch.id]: branch.space }));
  } catch {
    // Without session storage the next lookup asks each space.
  }
}

export function branchInfo(b: Branch): BranchInfo {
  rememberBranch(b);
  return { id: b.id, space: b.space, name: b.name, state: b.state };
}

export function changeSetInfo(cs: ChangeSet): ChangeSetInfo {
  return { id: cs.id, title: cs.title, state: cs.state, branches: cs.branches.map(branchInfo) };
}

/**
 * Finds a branch by id. The known space of the branch goes first, then the
 * space of the page, then the other spaces.
 */
export async function findBranch(id: string, hint?: string): Promise<Branch | null> {
  const known = knownSpaces()[id];
  const spaces = [...new Set([...(known ? [known] : []), ...(hint ? [hint] : []), ...session.spaces.map((s) => s.name)])];
  for (const space of spaces) {
    try {
      return await api.branch(space, id);
    } catch (error) {
      if (!(error instanceof ApiProblem) || error.status !== 404) throw error;
    }
  }
  return null;
}

class Current {
  info = $state<ContextInfo>({ readAt: { context: MAIN, asOf: null } });
  notice = $state<string | null>(null);
  private key = '';

  /** Reads the branch or the change set of a context. */
  async resolve(readAt: ReadAt, hint?: string): Promise<void> {
    const key = JSON.stringify(readAt);
    if (key === this.key) return;
    this.key = key;
    const info: ContextInfo = { readAt };
    try {
      if (readAt.context.kind === 'branch') {
        const branch = await findBranch(readAt.context.id, hint);
        if (branch) info.branch = branchInfo(branch);
        else this.notice = 'The branch of the context does not exist or you cannot read it. The page shows main.';
      } else if (readAt.context.kind === 'changeset') {
        info.changeSet = changeSetInfo(await api.changeSet(readAt.context.id));
      }
    } catch (error) {
      if (!(error instanceof ApiProblem)) throw error;
      this.notice = `The context cannot be read: ${error.message}. The page shows main.`;
      info.branch = undefined;
      info.changeSet = undefined;
    }
    if (key !== this.key) return;
    const stale = staleContextNotice(info);
    const missing = readAt.context.kind !== 'main' && !info.branch && !info.changeSet;
    if (stale || missing) {
      if (stale) this.notice = stale;
      this.key = JSON.stringify({ context: MAIN, asOf: readAt.asOf });
      this.info = { readAt: { context: MAIN, asOf: readAt.asOf } };
      router.navigate(router.withContext(this.info.readAt), { replace: true });
      return;
    }
    this.info = info;
  }

  dismiss(): void {
    this.notice = null;
  }
}

export const current = new Current();

/** The open branches of a context: the branch, or the branches of the change set. */
export async function contextBranches(readAt: ReadAt, hint?: string): Promise<BranchInfo[]> {
  const context = readAt.context;
  if (readAt.asOf || context.kind === 'main') return [];
  let branches: BranchInfo[];
  if (context.kind === 'branch') {
    const known = current.info.branch?.id === context.id ? current.info.branch : null;
    const found = known ?? (await findBranch(context.id, hint).then((b) => (b ? branchInfo(b) : null)));
    branches = found ? [found] : [];
  } else {
    const known = current.info.changeSet?.id === context.id ? current.info.changeSet : null;
    branches = (known ?? changeSetInfo(await api.changeSet(context.id))).branches;
  }
  return branches.filter((b) => !isFinal(b.state));
}

/**
 * The diff of the context in a space: the changes of its branch in that
 * space against main. It is empty on main and for a space without a branch.
 */
export async function contextDiff(readAt: ReadAt, space: string): Promise<DiffItem[]> {
  try {
    const branch = (await contextBranches(readAt, space)).find((b) => b.space === space);
    return branch ? await api.diff(space, branch.id) : [];
  } catch (error) {
    if (error instanceof ApiProblem) return [];
    throw error;
  }
}
