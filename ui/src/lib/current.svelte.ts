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

export function branchInfo(b: Branch): BranchInfo {
  return { id: b.id, space: b.space, name: b.name, state: b.state };
}

export function changeSetInfo(cs: ChangeSet): ChangeSetInfo {
  return { id: cs.id, title: cs.title, state: cs.state, branches: cs.branches.map(branchInfo) };
}

/** Finds a branch by id in any readable space. `null` when it does not exist or the space is not readable. */
export async function findBranch(id: string): Promise<Branch | null> {
  try {
    return await api.branchById(id);
  } catch (error) {
    if (error instanceof ApiProblem && error.status === 404) return null;
    throw error;
  }
}

class Current {
  info = $state<ContextInfo>({ readAt: { context: MAIN, asOf: null } });
  notice = $state<string | null>(null);
  private key = '';

  /** Reads the branch or the change set of a context. */
  async resolve(readAt: ReadAt): Promise<void> {
    const key = JSON.stringify(readAt);
    if (key === this.key) return;
    this.key = key;
    const info: ContextInfo = { readAt };
    try {
      if (readAt.context.kind === 'branch') {
        const branch = await findBranch(readAt.context.id);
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
export async function contextBranches(readAt: ReadAt): Promise<BranchInfo[]> {
  const context = readAt.context;
  if (readAt.asOf || context.kind === 'main') return [];
  let branches: BranchInfo[];
  if (context.kind === 'branch') {
    const known = current.info.branch?.id === context.id ? current.info.branch : null;
    const found = known ?? (await findBranch(context.id).then((b) => (b ? branchInfo(b) : null)));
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
    const branch = (await contextBranches(readAt)).find((b) => b.space === space);
    return branch ? await api.diff(space, branch.id) : [];
  } catch (error) {
    if (error instanceof ApiProblem) return [];
    throw error;
  }
}
