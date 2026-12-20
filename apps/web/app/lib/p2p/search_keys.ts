import { answer, core } from './core_load'

// The search rows of a sealed room or DM hold no words: each is HMAC-SHA256 under this device's
// search key of the room and the word, cut to 16 bytes, named with the device key it came from.
// A query word as long as `exact` or shorter matches whole words only, a longer one any word it
// starts, so a word longer than `exact` is held as each of its starts longer than `exact`.
export interface Keyed {
  // The rows a word is held as.
  rows(room: string, word: string): string[]
  // The row a query word looks for.
  row(room: string, word: string): string
}

// Every keyed row starts with this, which no word holds.
export const KEYED_MARK = '#'

export function keyedWords(key: Uint8Array, keyId: number, exact: number): Keyed {
  return {
    row: (room, word) => core().searchRow(key, keyId, room, word),
    rows: (room, word) => answer<string[]>(core().searchRows(key, keyId, room, word, exact)),
  }
}
