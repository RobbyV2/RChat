// The move's flows on this device's accounts: what the old device reads to send (grants from
// each account's site, settings, P2P data) and what the new device does with what arrives
// (signs in, applies settings, imports identities).
import { refusalOf } from '../api_errors'
import { client } from '../client/client'
import { accountAdmission } from '../client/book'
import { allowsAccountOrigin } from '../client/hosted_policy'
import { createSavedSession } from '../client/saved_session'
import type { AccountSession } from '../client/session'
import { switcherSession } from '../client/switch_actor'
import { sleep } from '../clock'
import { SECTIONS, buildConfig, decodeConfig, encodeConfig } from '../config_transfer'
import { parseApproveQr } from '../e2ee/devices'
import { configSourceOf } from '../selectors'
import type { How } from './frames'
import type { Held } from './manifest'
import type { Paired } from './protocol'
import type { Applied, ReceiverDeps } from './receiver'
import type { SenderDeps } from './sender'

// The sessions a move opened itself, so each step of it meets the same one.
const opened = new Map<string, AccountSession>()

const sessionOf = (origin: string, username: string): AccountSession => {
  const key = `${origin}\n${username}`
  const live = switcherSession({ origin, username })
  if (live) {
    opened.delete(key)
    return live
  }
  let made = opened.get(key)
  if (!made) {
    made = createSavedSession(origin, username)
    opened.set(key, made)
  }
  return made
}

const signedIn = (account: AccountSession, username: string) => {
  const s = account.store.getState()
  return s.me?.username === username && !s.guest && !s.authExpired && !s.signedOut
}

const reasonText = (e: unknown) => {
  const r = refusalOf(e)
  if (r.status === 404) return 'This site does not allow moves'
  if (r.status === 429) return 'Too many tries. Wait and try again'
  return e instanceof Error ? e.message : 'It did not work'
}

// The label of the P2P key the pair derives for one identity's data.
export const dumpKeyLabel = (origin: string, username: string, local: string) =>
  `dump\n${origin}\n${username}\n${local}`

export const senderDeps = (
  paired: Paired,
  raw: (label: string) => Uint8Array
): SenderDeps => ({
  binding: (origin, username) => paired.grantBinding(origin, username),
  async grant(origin, username, binding) {
    const account = sessionOf(origin, username)
    if (!signedIn(account, username)) return { refused: 'Not signed in on the old device' }
    try {
      const made = await account.api.moveGrant(binding.key, binding.pairing)
      return { id: made.id, grant: made.grant }
    } catch (e) {
      return { refused: reasonText(e) }
    }
  },
  async revoke(origin, username, id) {
    await sessionOf(origin, username).api.revokeMoveGrant(id)
  },
  async config(origin, username) {
    const account = sessionOf(origin, username)
    if (!signedIn(account, username)) return null
    const include = new Set(SECTIONS.map(s => s.key))
    return encodeConfig(buildConfig(configSourceOf(account.store.getState()), include))
  },
  async approve(origin, username, ask) {
    const q = parseApproveQr(ask)
    if (!q || q.username !== username) return 'mismatch'
    const account = sessionOf(origin, username)
    if (!signedIn(account, username)) return 'skipped'
    const state = account.store.getState()
    // Only a device that is approved itself can approve another.
    if (state.e2ee.device?.state !== 'active') return 'skipped'
    return state.e2eeApprove(q)
  },
  async dump(origin, username, local, files) {
    const app = sessionOf(origin, username).identities.get(local)
    if (!app) throw new Error('That identity is not on this device')
    const bytes = files ? await app.p2pTransfer.filesSize() : 0
    const out = await app.p2pTransfer.exportForMove(
      raw(dumpKeyLabel(origin, username, local)),
      files && bytes > 0
    )
    const key = out.files
    return {
      dump: out.dump,
      files: key
        ? {
            head: { id: key.id, salt: key.salt },
            bytes,
            write: piece => app.p2pTransfer.writeFiles(key, piece),
          }
        : null,
    }
  },
})

// How long the new device waits for its encryption device to ask for approval.
const APPROVAL_WAIT_MS = 10_000
const APPROVAL_STEP_MS = 250

export const held = (): Held => ({
  allows: origin => allowsAccountOrigin(origin),
  signedIn: (origin, username) => {
    const account = switcherSession({ origin, username })
    return !!account && signedIn(account, username)
  },
  admission: (origin, username) => accountAdmission(client.book.getState(), origin, username),
  identities: (origin, username) =>
    client.book
      .getState()
      .instances.find(i => i.origin === origin)
      ?.accounts.find(a => a.username === username)
      ?.identities.map(i => ({ local: i.local, ik: i.ik })) ?? [],
})

const done: Applied = { state: 'done' }

export const FILES_CUT = 'Some files did not arrive. Download the rest again from contacts'

// Where each identity of the old device landed here: its local id on this device.
const landedKey = (origin: string, username: string, local: string) =>
  `${origin}\n${username}\n${local}`

export interface Landed {
  get(key: string): string | undefined
  set(key: string, local: string): unknown
}

export const receiverDeps = (
  paired: Paired,
  landed: Landed = new Map<string, string>()
): ReceiverDeps => ({
  async approval(origin, username) {
    const account = sessionOf(origin, username)
    for (let waited = 0; waited <= APPROVAL_WAIT_MS; waited += APPROVAL_STEP_MS) {
      if (!signedIn(account, username)) return null
      const e2ee = account.store.getState().e2ee
      if (e2ee.device?.state === 'active') return null
      if (e2ee.device?.state === 'pending' && e2ee.ask) return e2ee.ask
      await sleep(account.time, APPROVAL_STEP_MS)
    }
    return null
  },
  async applyFiles(origin, username, local, head, stream, progress) {
    const account = sessionOf(origin, username)
    const app = account.identities.get(landed.get(landedKey(origin, username, local)) ?? local)
    if (!app || !signedIn(account, username))
      return { state: 'skipped', reason: 'Not signed in here' }
    const res = await app.p2pTransfer.takeFiles(
      stream,
      head,
      paired.keyFor(dumpKeyLabel(origin, username, local)),
      progress
    )
    return res.complete ? done : { state: 'refused', reason: FILES_CUT }
  },
  async signIn(origin, username, id, grant) {
    if (!allowsAccountOrigin(origin)) return { state: 'refused', reason: 'Not allowed here' }
    const account = sessionOf(origin, username)
    if (signedIn(account, username)) return { state: 'already' }
    try {
      await account.store.getState().moveIn(username, grant, paired.redeem(origin, username, id))
      return signedIn(account, username) ? done : { state: 'refused', reason: 'Sign in yourself' }
    } catch (e) {
      return { state: 'refused', reason: reasonText(e) }
    }
  },
  async applyConfig(origin, username, text) {
    const account = sessionOf(origin, username)
    if (!signedIn(account, username)) return { state: 'skipped', reason: 'Not signed in here' }
    const read = await decodeConfig(text)
    if (!read.ok) return { state: 'refused', reason: read.error }
    const state = account.store.getState()
    // Whether this device shows notifications is this device's choice.
    const doc = read.doc.notify
      ? { ...read.doc, notify: { ...read.doc.notify, desktop: state.notifyPrefs.desktop } }
      : read.doc
    const keys = SECTIONS.map(s => s.key).filter(k => doc[k] !== undefined)
    const error = await state.applyConfig(doc, keys, account.identities.get() ?? null)
    return error ? { state: 'refused', reason: error } : done
  },
  async applyDump(origin, username, local, how: Exclude<How, 'skip'>, bytes) {
    const account = sessionOf(origin, username)
    if (!signedIn(account, username)) return { state: 'skipped', reason: 'Not signed in here' }
    try {
      const app =
        how === 'add' ? account.identities.add() : (account.identities.get(local) ?? account.identities.add(local))
      landed.set(landedKey(origin, username, local), app.localId)
      const unlocked = await app.p2pTransfer.unlockDump(bytes)
      if (unlocked.already) return { state: 'already' }
      if (unlocked.kind === 'replace' && how !== 'replace')
        return { state: 'skipped', reason: 'Another identity is here' }
      const out = await app.p2pTransfer.apply(unlocked)
      return out.ok ? done : { state: 'refused', reason: out.error }
    } catch (e) {
      return { state: 'refused', reason: e instanceof Error ? e.message : 'The import failed' }
    }
  },
})
