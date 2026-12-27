import { useSyncExternalStore } from 'react'
import { useAccountIdentities } from '../client/p2p_react'
import { useStore } from '../client/react'
import { p2pName, personCalled } from '../names'
import { bytesOf } from '../p2p/canonical'
import { displayName } from '../p2p/contacts'
import { address, blind, peerIdOf } from '../p2p/letters/objects'
import { isContact } from '../p2p/letters/store'
import type { LetterNode } from './types'
import { hostedReply, type ReplyMode } from './compose'

export function useCarriers() {
  const apps = useAccountIdentities()
  const allowed = useStore(s => s.settings.p2p && !!s.me && !s.guest)
  const snapshot = () =>
    JSON.stringify(
      apps.map(app => {
        const s = app.useP2p.getState()
        return [
          s.enabled,
          s.me,
          s.name,
          s.badge?.confirmed,
          s.movedAt,
          s.movingAt,
          s.contacts.filter(isContact).map(c => [c.ik, displayName(c)]),
        ]
      })
    )
  useSyncExternalStore(
    notify => {
      const off = apps.map(a => a.useP2p.subscribe(notify))
      return () => off.forEach(fn => fn())
    },
    snapshot,
    snapshot
  )
  if (!allowed) return []
  return apps.flatMap(app => {
    const s = app.useP2p.getState()
    return s.enabled && s.me
      ? [
          {
            app,
            owner: s.me,
            name: s.name,
            contacts: s.contacts.filter(isContact),
            ready: !!app.p2p.letters() && !!s.badge?.confirmed && !s.movedAt && !s.movingAt,
          },
        ]
      : []
  })
}
export type Carriers = ReturnType<typeof useCarriers>

export function commonCarrier(carriers: Carriers, peers: string[]) {
  return carriers.find(c => c.ready && peers.every(a => c.contacts.some(p => p.ik === peerIdOf(a))))
}

export function recognized(raw: string, salt: string | undefined, carriers: Carriers) {
  if (!raw.startsWith('p2p~')) return raw
  const key = bytesOf(salt, 16)
  if (key)
    for (const c of carriers) {
      for (const ik of [c.owner, ...c.contacts.map(p => p.ik)])
        if (blind(key, ik) === raw.slice(4)) return address(ik)
    }
  return 'blind:' + raw.slice(4)
}

export function contactLabel(addr: string, carriers: Carriers) {
  const ik = peerIdOf(addr)
  for (const c of carriers) {
    if (c.owner === ik) return p2pName(c.name, true)
    const contact = c.contacts.find(p => p.ik === ik)
    if (contact) return p2pName(displayName(contact))
  }
  return p2pName('P2P identity')
}

export function mixedLabel(
  addr: string,
  author: string,
  salt: string | undefined,
  carriers: Carriers
) {
  const a = recognized(addr, salt, carriers)
  if (a.startsWith('blind:'))
    return peerIdOf(author)
      ? p2pName('a P2P contact of a peer')
      : personCalled('a P2P contact of ' + author)
  return peerIdOf(a) ? contactLabel(a, carriers) : null
}

export function mixedReply(
  home: string,
  account: string,
  cid: string,
  node: LetterNode,
  mode: ReplyMode,
  carriers: Carriers
) {
  const resolve = (addr: string) => recognized(addr, node.mixedSalt, carriers)
  const result = hostedReply(
    home,
    account,
    cid,
    {
      ...node,
      to: node.to.map(resolve),
      cc: node.cc.map(resolve),
      bcc: node.bcc?.map(resolve) ?? null,
    },
    mode
  )
  const reachable = (a: string) =>
    !a.startsWith('blind:') && (!peerIdOf(a) || !!commonCarrier(carriers, [a]))
  for (const field of ['to', 'cc'] as const)
    result[field] = result[field].filter(a => {
      if (reachable(a)) return true
      result.dropped.push({ addr: a, reason: 'unreachable' })
      return false
    })
  result.offerBcc = result.offerBcc.filter(reachable)
  if (result.dropped.length && !result.warnings.includes('dropped')) result.warnings.push('dropped')
  return result
}
