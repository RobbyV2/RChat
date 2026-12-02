import type { Live } from './place/live'
import type { PickKey } from './selection'
import type { Message } from './types'

// Where a message selection lives: the list whose rows are picked, and what its place can do
// with the picked ones. The store's selection actions, the selection bar and the selection
// actions all go through it, so a hosted list and a P2P list are selected the same way.

// What "everything" or "everything from one author" stands for.
export interface PickRule {
  author: string | null
  // The rows left out; absent where only a count of everything is asked for.
  except?: PickKey[]
}

export interface PickCount {
  // Messages the rule covers, and the ones among them the viewer may delete.
  total: number
  deletable: number
  // Only the messages on this device were counted: more may be deleted.
  atLeast: boolean
  // Nothing newer than this is deleted (a list whose place counts for it).
  upto?: number | null
}

export interface Picking {
  // The key the list's selection goes by; null while the list is not on screen.
  scope: () => string | null
  // The loaded rows, in order.
  rows: Live<Message[]>
  // The id a row is picked by; null for a row that cannot be picked.
  key: (m: Message) => PickKey | null
  // The author name the viewer's own rows carry.
  me: () => string | null
  // Whether the viewer may delete other people's messages here.
  moderates: () => boolean
  canDelete: (m: Message) => boolean
  dm: () => boolean
  // How a confirm names the list ("in #general").
  where: () => string
  // Whether authors have a handle next to their name.
  handles: boolean
  // The most rows a rule may leave out.
  exceptMax: number
  // What else the place does with picked rows: pins, links to them, forwards, and reading the
  // rows that are not loaded (to export everything).
  can: { pin: boolean; links: boolean; forward: boolean; pages: boolean }
  count: (rule: PickRule) => Promise<PickCount>
  // Deletes the rows with these keys; how many went.
  remove: (keys: PickKey[]) => Promise<number>
  // Deletes what a rule covers, as `counted` found it. Resolves to what to say once it is done,
  // or null when the place reports its own progress.
  removeAll: (rule: PickRule, counted: PickCount) => Promise<string | null>
}

// Finds the source of a scope that is not the instance's own (a P2P list); null when the scope
// is none of its.
export type PickingResolver = (owner: object, scope: string) => Picking | null

const resolvers: PickingResolver[] = []

export const addPickingResolver = (resolve: PickingResolver) => {
  resolvers.push(resolve)
}

export const offeredPicking = (owner: object, scope: string): Picking | null => {
  for (const resolve of resolvers) {
    const found = resolve(owner, scope)
    if (found) return found
  }
  return null
}
