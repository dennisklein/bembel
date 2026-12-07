// The edit flow of the context bar: which branch takes an edit, and the
// dialogs "Open a branch", "Open a change set" and "Add the space".
// See `design/screens#context`.

import { api, type Command, type CommandResult } from './api/ops';
import { decideEdit, formatContext, type EditDecision } from './context';
import { current } from './current.svelte';
import { live } from './live.svelte';
import { router } from './router.svelte';
import { session } from './session.svelte';

/** A question of the edit flow to the person. */
export type EditRequest =
  | { kind: 'open-branch'; space: string }
  | { kind: 'open-change-set'; space: string; branch?: string }
  | { kind: 'add-space'; space: string; changeSet: string; title: string };

/** The answer: the branch that takes the commands and the new context. */
export interface EditAnswer {
  branch: string;
  context: string;
}

class EditFlow {
  request = $state<EditRequest | null>(null);
  private resolve: ((answer: EditAnswer | null) => void) | null = null;

  ask(request: EditRequest): Promise<EditAnswer | null> {
    this.resolve?.(null);
    this.request = request;
    return new Promise((resolve) => (this.resolve = resolve));
  }

  answer(answer: EditAnswer | null): void {
    const resolve = this.resolve;
    this.resolve = null;
    this.request = null;
    resolve?.(answer);
  }
}

export const editFlow = new EditFlow();

/** The text of a command result for the live region. */
export function resultText(result: CommandResult, branch: string): string {
  const parts = [`Saved on ${branch === 'main' ? 'main' : 'the branch'}: ${result.events.length} change${result.events.length === 1 ? '' : 's'}.`];
  const added = result.findings.added;
  const notStop = added.filter((f) => f.level !== 'stop');
  if (notStop.length) parts.push(`New findings: ${notStop.map((f) => `${f.level} ${f.message}`).join('; ')}.`);
  if (result.findings.cleared.length) parts.push(`${result.findings.cleared.length} findings cleared.`);
  return parts.join(' ');
}

/** The editor of a page: decides each edit and sends the commands. */
export interface Editor {
  decide(space: string, options?: { writable?: boolean; denied?: boolean }): EditDecision;
  submit(decision: EditDecision, commands: Command[]): Promise<boolean>;
  /** The action of a read-only hint: opens a change set with the branch. */
  openChangeSet(branch: string, space: string): Promise<void>;
}

/**
 * Makes the editor of a page. `screenSpaces` gives the spaces of all fields
 * of the page; `after` runs after each sent batch.
 */
export function editor(options: { screenSpaces?: () => string[]; after?: () => void | Promise<void> } = {}): Editor {
  return {
    decide(space, opts = {}) {
      return decideEdit({
        info: current.info,
        space,
        screenSpaces: options.screenSpaces?.(),
        canWrite: session.can(space, 'branch.write'),
        ownerTeam: session.ownerTeam(space),
        writable: opts.writable,
        denied: opts.denied,
      });
    },

    async submit(decision, commands) {
      let branch: string;
      let context: string | null = null;
      switch (decision.mode) {
        case 'read-only':
          live.say(decision.hint);
          return false;
        case 'edit':
          branch = decision.branch;
          break;
        case 'open-branch':
        case 'open-change-set':
        case 'add-space': {
          const request: EditRequest =
            decision.mode === 'add-space'
              ? {
                  kind: 'add-space',
                  space: decision.space,
                  changeSet: decision.changeSet,
                  title: current.info.changeSet?.title ?? decision.changeSet,
                }
              : { kind: decision.mode, space: decision.space };
          const answer = await editFlow.ask(request);
          if (!answer) return false;
          branch = answer.branch;
          context = answer.context;
        }
      }
      const result = await api.submit(decision.space, branch, commands);
      const stop = result.findings.added.filter((f) => f.level === 'stop');
      if (stop.length) live.shout(`New stop finding: ${stop.map((f) => f.message).join('; ')}`);
      live.say(resultText(result, branch));
      if (context && context !== formatContext(current.info.readAt.context)) {
        const parsed = context.startsWith('branch:')
          ? { kind: 'branch' as const, id: context.slice(7) }
          : { kind: 'changeset' as const, id: context.slice(10) };
        router.navigate(router.withContext({ context: parsed, asOf: null }));
      } else {
        await options.after?.();
      }
      return true;
    },

    async openChangeSet(branch, space) {
      const answer = await editFlow.ask({ kind: 'open-change-set', space, branch });
      if (!answer) return;
      const id = answer.context.slice('changeset:'.length);
      router.navigate(router.withContext({ context: { kind: 'changeset', id }, asOf: null }));
    },
  };
}
