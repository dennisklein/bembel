// The contract client. It is the only module that calls the network.
// Types come from `schema.d.ts`, which `openapi-typescript` generates from
// `ui/openapi.json`. See `design/contract#operation-registry`.

import createClient, { type Middleware } from 'openapi-fetch';
import type { components, paths } from './schema';

export type Schemas = components['schemas'];
export type Problem = Schemas['Problem'];

/** A problem answer of the server (RFC 9457). */
export class ApiProblem extends Error {
  readonly problem: Problem;

  constructor(problem: Problem) {
    super(problem.detail ?? problem.title);
    this.name = 'ApiProblem';
    this.problem = problem;
  }

  get code(): string {
    return this.problem.code;
  }

  get status(): number {
    return this.problem.status;
  }
}

/** Makes a problem from an error body that is not a problem document. */
export function toProblem(body: unknown, status: number): ApiProblem {
  if (body && typeof body === 'object' && 'code' in body && 'status' in body) {
    return new ApiProblem(body as Problem);
  }
  const code = status === 0 ? 'server.unavailable' : status >= 500 ? 'server.error' : 'request.invalid';
  return new ApiProblem({
    type: `urn:bembel:problem:${code}`,
    code,
    title: status === 0 ? 'The server cannot be reached' : `The server answered ${status}`,
    status,
    detail: typeof body === 'string' && body.length < 500 ? body : undefined,
  });
}

type Listener = (status: number) => void;
const listeners = new Set<Listener>();
let csrf: string | undefined;

/** Sets the CSRF value of the session. Writes send it in `X-Bembel-Csrf`. */
export function setCsrf(value: string | undefined): void {
  csrf = value;
}

/** Calls `listener` with the status of each answer. */
export function onAnswer(listener: Listener): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

const headers: Middleware = {
  onRequest({ request }) {
    request.headers.set('Bembel-Origin', 'ui');
    if (request.method !== 'GET' && request.method !== 'HEAD' && csrf) {
      request.headers.set('X-Bembel-Csrf', csrf);
    }
    return request;
  },
  onResponse({ response }) {
    for (const listener of listeners) listener(response.status);
    return response;
  },
};

export const client = createClient<paths>({ baseUrl: '/v1', credentials: 'same-origin' });
client.use(headers);

/** A new `Idempotency-Key`. One logical write keeps its key over retries. */
export function newKey(): string {
  return crypto.randomUUID();
}

type Answer<T> = { data?: T; error?: unknown; response: Response };

/** Gives the data of an answer, or throws an `ApiProblem`. */
export async function unwrap<T>(call: Promise<Answer<T>>): Promise<T> {
  let answer: Answer<T>;
  try {
    answer = await call;
  } catch (error) {
    throw toProblem(error instanceof Error ? error.message : undefined, 0);
  }
  if (answer.error !== undefined || !answer.response.ok) {
    throw toProblem(answer.error, answer.response.status);
  }
  return answer.data as T;
}

/** Gives the data and the `ETag` of an answer. */
export async function unwrapTagged<T>(call: Promise<Answer<T>>): Promise<{ data: T; etag: string | null }> {
  const answer = await call;
  if (answer.error !== undefined || !answer.response.ok) {
    throw toProblem(answer.error, answer.response.status);
  }
  return { data: answer.data as T, etag: answer.response.headers.get('ETag') };
}
