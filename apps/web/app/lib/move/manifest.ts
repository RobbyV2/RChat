// What the old device offers and what the new device answers. The offer lists the instances,
// accounts and P2P identities of the old device's book that the person chose; the answer says,
// for each account, whether the new device wants to be signed in, whether it takes the
// settings, and how each identity lands there.
import type { Book } from '../client/book'
import type { How, Manifest, Plan } from './frames'

export const ACCOUNTS_MAX = 50
export const IDENTITIES_MAX = 8

export interface Choice {
  origin: string
  username: string
  settings: boolean
  // The identities to send, by their local id.
  identities: string[]
}

export const accountKey = (origin: string, username: string) => `${origin}\n${username}`

// Every account of the book with its settings and identities, as the choice starts out. Sites
// this device may not hold accounts of (`allowed`) are left out.
export const everything = (book: Book, allowed: (origin: string) => boolean): Choice[] =>
  book.instances
    .filter(i => allowed(i.origin))
    .flatMap(i =>
      i.accounts.map(a => ({
        origin: i.origin,
        username: a.username,
        settings: true,
        identities: a.identities.filter(x => x.ik !== null).map(x => x.local),
      }))
    )
    .slice(0, ACCOUNTS_MAX)

export const buildManifest = (
  book: Book,
  chosen: readonly Choice[],
  id: string,
  filesBytes: (origin: string, username: string, local: string) => number = () => 0,
  files = false
): Manifest => {
  const accounts: Manifest['accounts'] = []
  for (const c of chosen.slice(0, ACCOUNTS_MAX)) {
    const account = book.instances
      .find(i => i.origin === c.origin)
      ?.accounts.find(a => a.username === c.username)
    if (!account) continue
    accounts.push({
      origin: c.origin,
      username: c.username,
      ...(account.display ? { display: account.display } : {}),
      settings: c.settings,
      identities: account.identities
        .filter(x => x.ik !== null && c.identities.includes(x.local))
        .slice(0, IDENTITIES_MAX)
        .map(x => ({
          local: x.local,
          name: x.name,
          ik: x.ik as string,
          filesBytes: files ? filesBytes(c.origin, c.username, x.local) : 0,
        })),
    })
  }
  const origins = new Set(accounts.map(a => a.origin))
  return {
    kind: 'manifest',
    id,
    instances: book.instances
      .filter(i => origins.has(i.origin) || i.guest)
      .map(i => ({ origin: i.origin, id: i.id, name: i.name, guest: i.guest })),
    accounts,
    files,
  }
}

// What the new device holds, as far as the plan needs it.
export interface Held {
  // May this device hold accounts of the site at all.
  allows(origin: string): boolean
  // Signed in here already.
  signedIn(origin: string, username: string): boolean
  // Why the account can't be added (the device's account limit), or null.
  admission(origin: string, username: string): string | null
  // The identities this device holds for the account: local id and key.
  identities(origin: string, username: string): { local: string; ik: string | null }[]
}

export const NOT_ALLOWED = 'This device only uses its own site'

// How an offered identity lands by default: merged into the same identity when it is here,
// new when its slot is free, and otherwise left for the person to choose (`conflict`).
export const landing = (
  held: { local: string; ik: string | null }[],
  offered: { local: string; ik: string }
): { how: How; conflict: boolean; room: boolean } => {
  const room = held.length < IDENTITIES_MAX
  if (held.some(h => h.ik === offered.ik)) return { how: 'merge', conflict: false, room }
  const slot = held.find(h => h.local === offered.local)
  if (!slot || slot.ik === null) return { how: 'new', conflict: false, room }
  return { how: room ? 'add' : 'skip', conflict: true, room }
}

// The plan the new device starts from. Settings of an account already signed in here are not
// taken unless the person says so.
export const defaultPlan = (m: Manifest, held: Held): Plan['accounts'] =>
  m.accounts.map(a => {
    if (!held.allows(a.origin))
      return {
        origin: a.origin,
        username: a.username,
        signIn: false,
        refused: NOT_ALLOWED,
        settings: false,
        identities: [],
      }
    const here = held.signedIn(a.origin, a.username)
    const limit = here ? null : held.admission(a.origin, a.username)
    if (limit)
      return {
        origin: a.origin,
        username: a.username,
        signIn: false,
        refused: limit,
        settings: false,
        identities: [],
      }
    const mine = held.identities(a.origin, a.username)
    return {
      origin: a.origin,
      username: a.username,
      signIn: !here,
      settings: a.settings && !here,
      identities: a.identities.map(i => ({ local: i.local, how: landing(mine, i).how })),
    }
  })

export interface Conflict {
  origin: string
  username: string
  local: string
  name: string
  // Whether the account has room for it as another identity.
  room: boolean
}

// The identities the person must decide about: this device holds a different one in that slot.
export const conflicts = (m: Manifest, held: Held): Conflict[] =>
  m.accounts.flatMap(a =>
    held.allows(a.origin)
      ? a.identities.flatMap(i => {
          const l = landing(held.identities(a.origin, a.username), i)
          return l.conflict
            ? [
                {
                  origin: a.origin,
                  username: a.username,
                  local: i.local,
                  name: i.name,
                  room: l.room,
                },
              ]
            : []
        })
      : []
  )

export const withHow = (
  plan: Plan['accounts'],
  c: Pick<Conflict, 'origin' | 'username' | 'local'>,
  how: How
): Plan['accounts'] =>
  plan.map(a =>
    a.origin === c.origin && a.username === c.username
      ? { ...a, identities: a.identities.map(i => (i.local === c.local ? { ...i, how } : i)) }
      : a
  )

export const withSettings = (
  plan: Plan['accounts'],
  origin: string,
  username: string,
  settings: boolean
): Plan['accounts'] =>
  plan.map(a => (a.origin === origin && a.username === username ? { ...a, settings } : a))
