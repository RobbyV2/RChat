// The move's flows on this device's accounts: what the old device reads to send (grants from
// each account's site, settings, P2P data) and what the new device does with what arrives
// (signs in, applies settings, imports identities).
import { ask, sendTo } from '../asks'
import { refusalOf } from '../api_errors'
import { client } from '../client/client'
import { reserveIdentity, identityRecords } from '../client/identity_enrollment'
import { keyId } from '../p2p/keys'
import { accountAdmission } from '../client/book'
import { allowsAccountOrigin } from '../client/hosted_policy'
import { createSavedSession } from '../client/saved_session'
import type { AccountSession } from '../client/session'
import { switcherSession } from '../client/switch_actor'
import { SECTIONS, buildConfig, decodeConfig, encodeConfig } from '../config_transfer'
import { parseApproveQr } from '../e2ee/devices'
import { configSourceOf } from '../selectors'
import type { How } from './frames'
import type { Held } from './manifest'
import type { Paired } from './protocol'
import type { Applied, ReceiverDeps } from './receiver'
import type { SenderDeps } from './sender'

const sessionOf = (origin: string, username: string) => {
  const account = allowsAccountOrigin(origin) && switcherSession({ origin, username })
  if (!account || !signedIn(account, username)) throw new Error('Not signed in here')
  return account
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

export const senderDeps = (paired: Paired, raw: (label: string) => Uint8Array): SenderDeps => ({
  binding: (origin, username) => paired.grantBinding(origin, username),
  async grant(origin, username, binding) {
    try {
      const account = sessionOf(origin, username)
      const made = await sendTo(account, ask.moveGrant(binding.key, binding.pairing))
      return { id: made.id, grant: made.grant }
    } catch (e) {
      return { refused: reasonText(e) }
    }
  },
  async revoke(origin, username, id) {
    await sendTo(sessionOf(origin, username), ask.revokeMoveGrant(id))
  },
  async config(origin, username) {
    const account = sessionOf(origin, username)
    const include = new Set(SECTIONS.map(s => s.key))
    return encodeConfig(buildConfig(configSourceOf(account.store.getState()), include))
  },
  async approve(origin, username, ask) {
    const q = parseApproveQr(ask)
    if (!q || q.username !== username) return 'mismatch'
    const account = sessionOf(origin, username)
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
  async approval(origin, username, signal) {
    const account = sessionOf(origin, username)
    const mark = account.lifetime.sessionMark()
    return new Promise<string | null>(resolve => {
      const finish = (ask: string | null) => {
        off()
        stop()
        signal.removeEventListener('abort', cancel)
        resolve(ask)
      }
      const cancel = () => finish(null)
      const check = () => {
        const { settings, e2ee } = account.store.getState()
        if (
          signal.aborted ||
          !signedIn(account, username) ||
          account.lifetime.sessionMark() !== mark ||
          settings.e2ee !== true ||
          e2ee.device?.state === 'active' ||
          e2ee.setup === 'needs_key' ||
          !allowsAccountOrigin(origin)
        )
          return cancel()
        if (e2ee.device?.state === 'pending' && e2ee.ask) finish(e2ee.ask)
      }
      const off = account.store.subscribe(check)
      const stop = account.time.after(APPROVAL_WAIT_MS, cancel)
      signal.addEventListener('abort', cancel, { once: true })
      check()
    })
  },
  async applyFiles(origin, username, local, head, stream, progress) {
    const account = sessionOf(origin, username)
    const target = landed.get(landedKey(origin, username, local))
    const app = target && account.identities.get(target)
    if (!app) return { state: 'skipped', reason: 'Not signed in here' }
    const res = await app.p2pTransfer.takeFiles(
      stream,
      head,
      paired.keyFor(dumpKeyLabel(origin, username, local)),
      progress
    )
    return res.complete ? done : { state: 'refused', reason: FILES_CUT }
  },
  async signIn(origin, username, id, grant, signal) {
    if (!allowsAccountOrigin(origin)) return { state: 'refused', reason: 'Not allowed here' }
    const live = switcherSession({ origin, username })
    if (live && signedIn(live, username)) return { state: 'already' }
    const account = live ?? createSavedSession(origin, username)
    try {
      await account.store
        .getState()
        .moveIn(username, grant, paired.redeem(origin, username, id), signal)
      return signedIn(account, username) ? done : { state: 'refused', reason: 'Sign in yourself' }
    } catch (e) {
      return { state: 'refused', reason: reasonText(e) }
    } finally {
      if (
        !live &&
        !account.store.getState().me &&
        client.live().includes(account) &&
        account !== client.shown() &&
        account.credentialTarget === username
      )
        account.store.dispose()
    }
  },
  async applyConfig(origin, username, text) {
    const account = sessionOf(origin, username)
    const mark = account.lifetime.sessionMark()
    const read = await decodeConfig(text)
    if (account.lifetime.sessionMark() !== mark || sessionOf(origin, username) !== account)
      return { state: 'skipped', reason: 'The account changed' }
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
  async applyDump(origin, username, local, how: Exclude<How, 'skip'>, bytes, offered) {
    let reserved: Awaited<ReturnType<typeof reserveIdentity>> | undefined
    try {
      const account = sessionOf(origin, username)
      const records = identityRecords(client.readStoredBook(), origin, username) ?? []
      const existing =
        how === 'merge'
          ? records.find(i => i.ik === offered.ik)
          : how === 'add'
            ? undefined
            : records.find(i => i.local === local)
      if (!existing && (how === 'merge' || how === 'replace'))
        return { state: 'skipped', reason: 'The selected identity changed' }
      if (!existing) reserved = await reserveIdentity(account, offered.name)
      const app = reserved?.app ?? (existing && account.identities.get(existing.local))
      if (!app) return { state: 'skipped', reason: 'That identity is not available' }
      const unlocked = await app.p2pTransfer.unlockDump(bytes)
      if (
        keyId(unlocked.dump.self.ik.pk) !== offered.ik ||
        (reserved && !reserved.current()) ||
        sessionOf(origin, username) !== account
      )
        return { state: 'refused', reason: 'The selected identity changed' }
      if (
        unlocked.kind === 'replace' &&
        (how !== 'replace' || existing?.ik !== unlocked.destinationKey)
      )
        return { state: 'skipped', reason: 'Another identity is here' }
      if (!unlocked.already) {
        const out = await app.p2pTransfer.apply(unlocked)
        if (!out.ok) return { state: 'refused', reason: out.error }
      }
      reserved = undefined
      landed.set(landedKey(origin, username, local), app.localId)
      return unlocked.already ? { state: 'already' } : done
    } catch (e) {
      return { state: 'refused', reason: e instanceof Error ? e.message : 'The import failed' }
    } finally {
      await reserved?.cancel()
    }
  },
})
