import type { AccountSession } from '../client/session'
import { peerIdOf } from '../p2p/letters/objects'
import { letterBlock } from '../policy'
import { remoteHosts } from '../fed/connections'
import { letterHost } from './address'
import type { LetterDraft } from './types'
import type { LettersService } from './remote'
import type { Review } from './sealed_mail'
import type { ForwardSelection } from './forward'
import { allAddresses, submitAccount } from './mixed'
import { prepareHosted } from './mixed_files'
import { accountBridge } from './mixed_auth'
import { commonCarrier, type Carriers } from './mixed_contacts'

interface Delivery {
  owner: AccountSession
  account: string
  service: LettersService
  carriers: Carriers
  reply?: { cid: string; salt?: string }
  forward: boolean
  sealed: boolean
}

// Prepare once so a delayed operation cannot switch to a different account or
// carrier. The carrier performs its usual contact and badge checks when sending.
export function delivery(
  action: Delivery,
  draft: LetterDraft,
  review?: Review,
  attachments: File[] = [],
  selection?: ForwardSelection
) {
  const { owner, account, service, reply, forward, sealed } = action
  const session = owner.lifetime.sessionMark()
  const s = owner.store.getState()
  const token = s.token
  const instance = s.instance?.id
  const peers = allAddresses(draft).filter(peerIdOf)
  const remote =
    remoteHosts(
      allAddresses(draft).filter(a => !peerIdOf(a)),
      letterHost(owner.conn.origin)
    ).length > 0
  const carrier = peers.length ? commonCarrier(action.carriers, peers) : undefined
  const bridge = accountBridge(owner, account)
  if (peers.length && !carrier)
    throw new Error('Choose contacts of one active identity with an account badge.')
  if ((sealed || draft.sealed) && !review)
    throw new Error('Review the sealed letter before sending.')
  if (review && (peers.length || attachments.length || selection))
    throw new Error('Review the recipients and attachments again.')
  if (forward && (!selection || !service.forward || review || attachments.length))
    throw new Error('Reopen the letter before forwarding.')
  const check = () => {
    const current = owner.store.getState()
    if (
      session.aborted ||
      session !== owner.lifetime.sessionMark() ||
      current.me?.username !== account ||
      current.guest ||
      current.authExpired ||
      current.signedOut ||
      !current.token ||
      current.token !== token ||
      current.instance?.id !== instance
    )
      throw new Error('This account changed. Reopen Letters.')
    const block = letterBlock(current, remote, !!attachments.length || !!selection?.includeFiles)
    if (block) throw new Error(block)
  }
  return async () => {
    check()
    if (carrier) {
      const letters = carrier.app.p2p.letters()
      if (
        !letters ||
        owner.identities.get(carrier.app.localId) !== carrier.app ||
        !carrier.app.isCurrent() ||
        carrier.app.useP2p.getState().me !== carrier.owner
      )
        throw new Error('This P2P identity changed. Reopen Letters.')
      if (forward && selection)
        await letters.carryForward(draft, selection, carrier.owner, bridge.author)
      else await letters.carry(draft, reply?.salt, carrier.owner, bridge.author, attachments)
      return 'Letter accepted. Peer copies queued for delivery.'
    }
    if (forward && selection && service.forward) {
      const sent = await service.forward(selection, draft)
      return sent.remote?.length ? 'Forward queued for delivery.' : 'Letter forwarded.'
    }
    if (reply?.salt !== undefined || attachments.length) {
      if (review || draft.sealed) throw new Error('Peer delivery needs a plain letter.')
      const files = await prepareHosted(owner, account, attachments)
      check()
      await submitAccount(
        bridge,
        draft,
        reply?.salt,
        Math.floor(owner.time.now() / 1000),
        undefined,
        files.map(f => f.meta),
        async () => {
          const tokens: string[] = []
          for (const f of files) {
            check()
            if (!bridge.upload) throw new Error('Attachments are unavailable for this letter.')
            tokens.push(await bridge.upload(f.file))
          }
          return tokens
        }
      )
      return reply ? 'Reply accepted for delivery.' : 'Letter accepted for delivery.'
    }
    const sent = review
      ? await review.send()
      : reply
        ? await service.reply(reply.cid, draft)
        : await service.create(draft)
    return sent.remote?.length
      ? 'Queued for delivery to other instances.'
      : reply
        ? 'Reply sent.'
        : 'Letter sent.'
  }
}
