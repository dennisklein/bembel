// The context of a read and the edit rules of the context bar.
// See `design/screens#context` and `design/data-model#contexts-and-as-of`.

const ULID = '[0-9A-HJKMNP-TV-Z]{26}';
const BRANCH = new RegExp(`^branch:(br_${ULID})$`);
const CHANGE_SET = new RegExp(`^changeset:(cs_${ULID})$`);

export type Context = { kind: 'main' } | { kind: 'branch'; id: string } | { kind: 'changeset'; id: string };

/** A context with an optional "as of" time. */
export interface ReadAt {
  context: Context;
  asOf: string | null;
}

export const MAIN: Context = { kind: 'main' };

/** Parses the text form of a context. Gives `null` for a bad text. */
export function parseContext(text: string | null | undefined): Context | null {
  if (!text || text === 'main') return MAIN;
  const branch = BRANCH.exec(text);
  if (branch) return { kind: 'branch', id: branch[1] };
  const set = CHANGE_SET.exec(text);
  if (set) return { kind: 'changeset', id: set[1] };
  return null;
}

export function formatContext(context: Context): string {
  return context.kind === 'main' ? 'main' : `${context.kind}:${context.id}`;
}

/** True when the time is an RFC 3339 time. */
export function isTime(text: string): boolean {
  return /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:\d{2})$/.test(text) && !isNaN(Date.parse(text));
}

/** Reads `?context=` and `?as_of=` of a URL. A bad value gives main. */
export function readAtOf(search: URLSearchParams): { readAt: ReadAt; invalid: boolean } {
  const context = parseContext(search.get('context'));
  const asOfText = search.get('as_of');
  const asOf = asOfText && isTime(asOfText) ? asOfText : null;
  return {
    readAt: { context: context ?? MAIN, asOf },
    invalid: context === null || (asOfText !== null && asOf === null),
  };
}

/** The query parameters of a context for the contract. */
export function readParams(readAt: ReadAt): { context?: string; as_of?: string } {
  const out: { context?: string; as_of?: string } = {};
  if (readAt.context.kind !== 'main') out.context = formatContext(readAt.context);
  if (readAt.asOf) out.as_of = readAt.asOf;
  return out;
}

/** Sets or removes the context parameters of a URL search. */
export function withReadAt(search: URLSearchParams, readAt: ReadAt): URLSearchParams {
  const next = new URLSearchParams(search);
  next.delete('context');
  next.delete('as_of');
  const params = readParams(readAt);
  if (params.context) next.set('context', params.context);
  if (params.as_of) next.set('as_of', params.as_of);
  return next;
}

/** A branch as the edit rules need it. */
export interface BranchInfo {
  id: string;
  space: string;
  name: string;
  state: 'open' | 'review' | 'approved' | 'joined' | 'closed';
}

/** A change set as the edit rules need it. */
export interface ChangeSetInfo {
  id: string;
  title: string;
  state: 'open' | 'joining' | 'joined' | 'stopped';
  branches: BranchInfo[];
}

/** What the context bar knows about the current context. */
export interface ContextInfo {
  readAt: ReadAt;
  branch?: BranchInfo;
  changeSet?: ChangeSetInfo;
}

/** True when a branch takes no more commands. */
export function isFinal(state: BranchInfo['state']): boolean {
  return state === 'joined' || state === 'closed';
}

/** The short text of a context, for the bar and the page title. */
export function contextLabel(info: ContextInfo): string {
  const { context, asOf } = info.readAt;
  let text: string;
  if (context.kind === 'main') text = 'Main';
  else if (context.kind === 'branch') {
    text = info.branch ? `Branch ${info.branch.name} in ${info.branch.space}` : `Branch ${context.id}`;
  } else {
    text = info.changeSet ? `Change set ${info.changeSet.title}` : `Change set ${context.id}`;
  }
  return asOf ? `${text}, as of ${asOf}` : text;
}

/**
 * A default context that is joined, closed or stopped opens as main. Gives
 * the notice text in that case.
 */
export function staleContextNotice(info: ContextInfo): string | null {
  if (info.branch && isFinal(info.branch.state)) {
    return `The branch ${info.branch.name} is ${info.branch.state}. The page shows main.`;
  }
  if (info.changeSet && (info.changeSet.state === 'joined' || info.changeSet.state === 'stopped')) {
    return `The change set ${info.changeSet.title} is ${info.changeSet.state}. The page shows main.`;
  }
  return null;
}

/** What happens when a person edits a field. */
export type EditDecision =
  | { mode: 'edit'; space: string; branch: string }
  | { mode: 'open-branch'; space: string }
  | { mode: 'open-change-set'; space: string; branch?: string }
  | { mode: 'add-space'; space: string; changeSet: string }
  | {
      mode: 'read-only';
      reason: 'no-access' | 'as-of' | 'computed' | 'no-permission' | 'other-space' | 'branch-final';
      hint: string;
      /** The action of the hint: `change-sets.create` with the branch. */
      action?: { kind: 'open-change-set'; branch: string; space: string };
    };

/** The input of the edit rules for one field of one record. */
export interface EditInput {
  info: ContextInfo;
  /** The space that owns the fact. */
  space: string;
  /** The spaces of all fields of the screen. */
  screenSpaces?: string[];
  /** True when the person has `branch.write` in `space`. */
  canWrite: boolean;
  ownerTeam?: string;
  /** True for a column of a space that the person cannot read. */
  denied?: boolean;
  /** False for computed and observed fields. */
  writable?: boolean;
}

/** The edit rules of `design/screens#context`. */
export function decideEdit(input: EditInput): EditDecision {
  const { info, space } = input;
  if (input.denied) return { mode: 'read-only', reason: 'no-access', hint: 'No access.' };
  if (info.readAt.asOf) {
    return { mode: 'read-only', reason: 'as-of', hint: `Read only: the page shows ${info.readAt.asOf}.` };
  }
  if (input.writable === false) {
    return { mode: 'read-only', reason: 'computed', hint: 'Read only: the engine or a source gives this value.' };
  }
  if (!input.canWrite) {
    const owner = input.ownerTeam ? ` Owned by the team ${input.ownerTeam}.` : '';
    return { mode: 'read-only', reason: 'no-permission', hint: `Read only.${owner}` };
  }
  const context = info.readAt.context;
  if (context.kind === 'main') {
    const spaces = new Set([...(input.screenSpaces ?? []), space]);
    return spaces.size > 1 ? { mode: 'open-change-set', space } : { mode: 'open-branch', space };
  }
  if (context.kind === 'branch') {
    const branch = info.branch;
    if (branch && branch.space !== space) {
      return {
        mode: 'read-only',
        reason: 'other-space',
        hint: `Owned by ${space}. Open a change set to edit.`,
        action: { kind: 'open-change-set', branch: branch.id, space },
      };
    }
    if (branch && isFinal(branch.state)) {
      return { mode: 'read-only', reason: 'branch-final', hint: `Read only: the branch is ${branch.state}.` };
    }
    return { mode: 'edit', space, branch: context.id };
  }
  const set = info.changeSet;
  const branch = set?.branches.find((b) => b.space === space && !isFinal(b.state));
  if (branch) return { mode: 'edit', space, branch: branch.id };
  return { mode: 'add-space', space, changeSet: context.id };
}

/** True when the decision lets the person start an edit. */
export function canStartEdit(decision: EditDecision): boolean {
  return decision.mode !== 'read-only';
}
