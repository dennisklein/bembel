// The context of the current URL with the branch or change set it names.
// See `design/screens#context`.

import { ApiProblem } from './api/client';
import { api, type Branch, type ChangeSet } from './api/ops';
import { MAIN, staleContextNotice, type BranchInfo, type ChangeSetInfo, type ContextInfo, type ReadAt } from './context';
import { router } from './router.svelte';
import { session } from './session.svelte';

export function branchInfo(b: Branch): BranchInfo {
  return { id: b.id, space: b.space, name: b.name, state: b.state };
}

export function changeSetInfo(cs: ChangeSet): ChangeSetInfo {
  return { id: cs.id, title: cs.title, state: cs.state, branches: cs.branches.map(branchInfo) };
}

/** Finds a branch by id. The space of the page goes first. */
export async function findBranch(id: string, hint?: string): Promise<Branch | null> {
  const spaces = [...new Set([...(hint ? [hint] : []), ...session.spaces.map((s) => s.name)])];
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
