// All lookups, including those for remote users, go through the session's own API.
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { b64u, utf8 } from '../e2ee/bytes'
import { sha256 } from '../crypto/hash'
import { checkedBinding, makeLetterPublication, pinLetterKey } from '../e2ee/letter_key'
import { keepsPhotoDetails } from '../photo_details'
import { readLocal, writeLocal } from '../settings'
import { parseQualified } from '../qualified'
import { normalizeAddress } from './address'
import { buildSealed, openCopies, type Opened } from './seal_chain'
import { checkFileBudget, encryptedFiles, fileContents } from './seal_files'
import { CANNOT_OPEN } from './seal_crypto'
import { sealedEvidence } from './report'
import type { ForwardChoice } from '../fed/reports'
import type { LetterDraft } from './types'
import type { RemoteLetterThread } from './remote'

export type SealedMail = ReturnType<typeof sealedMail>
export type Review = Awaited<ReturnType<SealedMail['prepare']>>

export function sealedMail(account: AccountSession, username: string) {
  const session = account.lifetime.sessionMark()
  const state = () => {
    const s = account.store.getState()
    if (
      session.aborted ||
      account.lifetime.sessionMark() !== session ||
      s.me?.username !== username ||
      s.signedOut ||
      s.guest ||
      s.authExpired
    )
      throw new Error('This account changed. Open Letters again.')
    return s
  }
  const device = () => {
    const d = state().e2eeLetterDevice()
    if (!d) throw new Error('Approve this device and turn on encrypted history backup first.')
    return d
  }
  const own = async () => {
    const d = device()
    const view = await sendTo(account, ask.call(ops.letters_own_keys, {}))
    if (
      view.address !== normalizeAddress(username, account.conn.origin) ||
      device().openLetter !== d.openLetter
    )
      throw new Error('This Letter key belongs to another account or instance.')
    return { ...view, d }
  }
  const setup = async (rotate = false) => {
    const me = await own()
    const current = me.active && checkedBinding(me.active, me.address, me.now)
    if (current && (current.uid !== me.uid || current.aek !== state().e2ee.ownAek))
      throw new Error('Your encryption identity changed. Check your devices.')
    const made =
      !current || rotate
        ? await makeLetterPublication(
            me.d,
            me.address,
            me.uid,
            Math.max(me.now, current ? Number(current.created) + 1 : 0)
          )
        : null
    const active = made?.key ?? me.active
    if (!active) throw new Error('Set up a Letter key first.')
    const binding = checkedBinding(active, me.address, me.now)
    if (binding.uid !== me.uid || binding.aek !== state().e2ee.ownAek)
      throw new Error('Your encryption identity changed. Check your devices.')
    const item = made?.backup ?? me.items.find(i => i.public === b64u(binding.pub))
    if (!item) throw new Error('This Letter key is missing from the backup.')
    await me.d.openLetter(item, me.address, '', new Uint8Array())
    if (device().openLetter !== me.d.openLetter || state().e2ee.ownAek !== binding.aek)
      throw new Error('Your encryption identity changed. Check your devices.')
    if (made) await sendTo(account, ask.call(ops.letters_put_key, { body: made }))
    return { me, binding }
  }
  const file = async (message: Opened, ord: number, signal?: AbortSignal) => {
    const d = device()
    const { core, id, content, forwarded } = message
    const index = ord - core.files.length
    const meta = index < 0 ? core.files[ord] : forwarded?.metas[index]
    const secret = index < 0 ? content.files[ord] : forwarded?.files[index]
    if (!Number.isSafeInteger(ord) || message.request || !meta || !secret)
      throw new Error(CANNOT_OPEN)
    const { data } = await sendTo(
      account,
      ask.call(ops.letters_sealed_file, {
        path: { cid: core.cid || id, id, ord },
        signal,
      })
    )
    signal?.throwIfAborted()
    const blob = await fileContents(data, meta, secret)
    signal?.throwIfAborted()
    if (device().openLetter !== d.openLetter) throw new Error(CANNOT_OPEN)
    return blob
  }
  return {
    async recover(rotate = false) {
      await setup(rotate)
    },
    async read(thread: RemoteLetterThread): Promise<RemoteLetterThread> {
      if (!thread.messages.some(m => m.sealed)) return thread
      try {
        const me = await own()
        const opened = await openCopies(
          thread.messages.filter(m => !m.hidden),
          me.address,
          me.items,
          me.d
        )
        if (device().openLetter !== me.d.openLetter) throw new Error(CANNOT_OPEN)
        return { ...thread, opened }
      } catch {
        return { ...thread, opened: new Map() }
      }
    },
    async prepare(
      draft: LetterDraft,
      files: File[],
      parent?: Opened,
      forward?: Opened,
      includeForwardFiles = false,
      scheduled?: { at: number; confirmation: string }
    ) {
      if (
        !draft.sealed ||
        draft.parent !== parent?.id ||
        (parent && draft.cid !== (parent.core.cid || parent.id)) ||
        (parent && forward) ||
        (includeForwardFiles && !forward)
      )
        throw new Error('Open the sealed message before replying.')
      if (parent?.request || forward?.request) throw new Error('Accept this letter request first.')
      const originals = includeForwardFiles && forward ? forward.content.files : []
      checkFileBudget([...files, ...originals])
      const { me, binding } = await setup()
      const full = (a: string) => normalizeAddress(a, account.conn.origin)
      const seen = new Set([me.address])
      const unique = (a: string[]) =>
        a.map(full).filter(value => {
          if (seen.has(value)) return false
          seen.add(value)
          return true
        })
      const to = unique(draft.to)
      const cc = unique(draft.cc)
      if (draft.bcc.some(a => seen.has(full(a)) && full(a) !== me.address))
        throw new Error('Remove the Bcc recipient from To and Cc before sending.')
      const bcc = unique(draft.bcc)
      if (seen.size < 2) throw new Error('Add a recipient other than yourself.')
      if (seen.size > 51) throw new Error('A letter can go to at most 50 people.')
      const keys = new Map([[me.address, binding.pub]])
      const unverified: string[] = []
      for (const address of [...to, ...cc, ...bcc]) {
        const { key } = await sendTo(
          account,
          ask.call(ops.letters_lookup_key, { query: { address } })
        )
        if (!key) throw new Error(`${address} hasn't set up encryption. Remove them to continue.`)
        const checked = checkedBinding(key, address, me.now)
        const { name, host } = parseQualified(address)
        const local = host === parseQualified(me.address).host
        const peer = local ? await state().e2eePeer(name) : null
        if (local && (!peer || peer.aek !== checked.aek || peer.trust === 'changed'))
          throw new Error(`Verify the changed encryption key for ${address} before sending.`)
        const verified = peer?.trust === 'verified'
        if (!verified) {
          if (state().e2ee.prefs.verifiedOnly) throw new Error(`Verify ${address} before sending.`)
          unverified.push(address)
        }
        const slot =
          'rchat_letter_pin:' +
          b64u(sha256(utf8(JSON.stringify([account.conn.origin, username, me.uid, address]))))
        const pin = pinLetterKey(checked, readLocal(slot), verified)
        writeLocal(slot, pin)
        if (readLocal(slot) !== pin)
          throw new Error('This device could not remember the recipient key.')
        keys.set(address, checked.pub)
      }
      // Scheduling rebuilds the core with its intended issue time. A review
      // authorizes exactly these keys, recipients and trust decisions.
      const confirmation = JSON.stringify([
        me.uid,
        binding.aek,
        [...keys].map(([who, key]) => [who, b64u(key)]),
        unverified,
      ])
      if (scheduled && scheduled.confirmation !== confirmation)
        throw new Error('The recipient keys changed. Review encryption again.')
      const keepDetails = keepsPhotoDetails(account.conn, username)
      // Open the held files on this device and give the snapshot independent
      // keys and ciphertext. No source key, URL or recipient list is copied.
      const copies = forward
        ? await Promise.all(
            originals.map(
              async (f, i) => new File([await file(forward, i)], f.name, { type: f.mime })
            )
          )
        : []
      const body = buildSealed({
        author: me.address,
        uid: me.uid,
        now: scheduled ? Math.floor(scheduled.at / 1000) : me.now,
        to,
        cc,
        bcc,
        subject: draft.subject,
        body: draft.body,
        keys,
        parent,
        forward,
        files: await encryptedFiles(files, keepDetails),
        forwardFiles: await encryptedFiles(copies, keepDetails),
      })
      return {
        unverified,
        confirmation,
        send: async () => {
          if (scheduled) {
            const current = await own()
            const active =
              current.active && checkedBinding(current.active, current.address, current.now)
            if (
              !active ||
              current.uid !== me.uid ||
              b64u(active.pub) !== b64u(binding.pub) ||
              Math.abs(current.now - Math.floor(scheduled.at / 1000)) > 300
            )
              throw new Error('The scheduled letter needs a new encryption review.')
            for (const [address, expected] of keys) {
              state()
              if (address === me.address) continue
              const { key } = await sendTo(
                account,
                ask.call(ops.letters_lookup_key, { query: { address } })
              )
              const checked = key && checkedBinding(key, address, current.now)
              if (!checked || b64u(checked.pub) !== b64u(expected))
                throw new Error('A recipient key changed. Review encryption again.')
              const { name, host } = parseQualified(address)
              if (host === parseQualified(me.address).host) {
                const peer = await state().e2eePeer(name)
                if (
                  !peer ||
                  peer.aek !== checked.aek ||
                  peer.trust === 'changed' ||
                  (!unverified.includes(address) && peer.trust !== 'verified')
                )
                  throw new Error('A recipient identity changed. Review encryption again.')
              }
            }
          }
          if (
            state().e2ee.ownAek !== binding.aek ||
            device().openLetter !== me.d.openLetter ||
            (unverified.length && state().e2ee.prefs.verifiedOnly)
          )
            throw new Error('Check your encryption settings before sending.')
          return sendTo(account, ask.call(ops.letters_send_sealed, { body }))
        },
      }
    },
    file,
    async report(message: Opened, note: string, choice?: ForwardChoice) {
      device()
      const { core, id, raw, key } = message
      return sendTo(
        account,
        ask.call(ops.letters_report_sealed, {
          path: { cid: core.cid || id, id },
          body: { ...sealedEvidence(raw, key, note), ...choice },
        })
      )
    },
  }
}
