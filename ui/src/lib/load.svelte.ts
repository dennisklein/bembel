// The state of one asynchronous read of a page.

import { ApiProblem } from './api/client';

export class Load<T> {
  data = $state<T | undefined>(undefined);
  problem = $state<ApiProblem | null>(null);
  loading = $state(false);
  private run_id = 0;

  constructor(private readonly read: () => Promise<T>) {}

  /** Reads again. An older read that ends later is dropped. */
  async run(): Promise<void> {
    const id = ++this.run_id;
    this.loading = true;
    this.problem = null;
    try {
      const data = await this.read();
      if (id === this.run_id) this.data = data;
    } catch (error) {
      if (id !== this.run_id) return;
      if (error instanceof ApiProblem) this.problem = error;
      else throw error;
    } finally {
      if (id === this.run_id) this.loading = false;
    }
  }
}

/** Gives `fallback` when the read fails with one of the codes. */
export async function orElse<T>(read: Promise<T>, fallback: T, codes = ['not-found', 'permission.denied']): Promise<T> {
  try {
    return await read;
  } catch (error) {
    if (error instanceof ApiProblem && (codes.includes(error.code) || error.status === 404)) return fallback;
    throw error;
  }
}
