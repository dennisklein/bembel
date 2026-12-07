// A cache of the words of each space for one page.

import { ApiProblem } from './api/client';
import { api, type Word } from './api/ops';
import { pinSpace, wordOf } from './words';

export class WordCache {
  private spaces = new Map<string, Promise<Word[]>>();

  constructor(
    private readonly context: string | undefined,
    private readonly known: () => string[],
  ) {}

  words(space: string): Promise<Word[]> {
    let words = this.spaces.get(space);
    if (!words) {
      words = api.words(space, this.context ? { context: this.context } : {});
      this.spaces.set(space, words);
    }
    return words;
  }

  /** The space of a word reference: the space of a pin, else the first space that holds the word. */
  async spaceOf(ref: string): Promise<string> {
    const pinned = pinSpace(ref);
    if (pinned) return pinned;
    const name = wordOf(ref);
    for (const space of this.known()) {
      try {
        if ((await this.words(space)).some((w) => w.name === name)) return space;
      } catch (error) {
        if (!(error instanceof ApiProblem)) throw error;
      }
    }
    throw new ApiProblem({
      type: 'urn:bembel:problem:word.unknown',
      code: 'word.unknown',
      title: 'The word is unknown',
      status: 422,
      detail: `No readable space holds the word ${ref}.`,
    });
  }
}
