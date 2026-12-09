// A P2P contact's menu: on the P2P page, in the contact's dialog and on Home's P2P card.

import { Ban, MessageCircle, Pencil, ShieldCheck, Trash2 } from 'lucide-react'

import { displayName, type Contact } from '../p2p/contacts'
import { openActionMenu } from './menu'
import type { Action, ActionCtx } from './types'
import { identityActions } from './identity'
import { unnamed } from '../names'
export const peerContact = identityActions(identity => {
  // The contact as it is now; none once it is gone.
  const contactOf = ({ target }: ActionCtx): Contact | null =>
    target.kind === 'p2p_contact'
      ? (identity()
          .useP2p.getState()
          .contacts.find(c => c.ik === target.c.ik) ?? null)
      : null

  const mutual = (ctx: ActionCtx) => {
    const c = contactOf(ctx)
    return c?.state === 'mutual' ? c : null
  }

  const unblocked = (ctx: ActionCtx) => {
    const c = contactOf(ctx)
    return c && c.state !== 'blocked' ? c : null
  }

  const asked = (verb: string, c: Contact, acct = identity().owner) =>
    `${verb} ${acct.store.getState().streamer ? 'this contact' : displayName(c)}?`

  const onContact = { scope: 'p2p', targets: ['p2p_contact'] } as const

  const p2pContactActions: Action[] = [
    {
      id: 'p2p_contact_message',
      title: 'Message',
      icon: MessageCircle,
      ...onContact,
      order: 100,
      available: ctx => mutual(ctx) !== null,
      run: ctx => {
        const c = mutual(ctx)
        if (c) void identity().p2pDm.openDm(c.ik)
      },
    },
    {
      id: 'p2p_contact_rename',
      title: 'Rename',
      icon: Pencil,
      ...onContact,
      order: 300,
      available: ctx => unblocked(ctx) !== null,
      run: ctx => {
        const c = unblocked(ctx)
        if (c) identity().p2p.openDialog({ kind: 'rename', ik: c.ik })
      },
    },
    {
      id: 'p2p_contact_verify',
      title: 'Verify',
      icon: ShieldCheck,
      ...onContact,
      order: 310,
      available: ctx => unblocked(ctx) !== null,
      run: ctx => {
        const c = unblocked(ctx)
        if (c) identity().p2p.openDialog({ kind: 'verify', ik: c.ik })
      },
    },
    {
      id: 'p2p_contact_block',
      title: 'Block',
      icon: Ban,
      danger: true,
      ...onContact,
      order: 800,
      available: ctx => unblocked(ctx) !== null,
      run: ctx => {
        const c = unblocked(ctx)
        if (!c) return
        ctx.acct.store.getState().askConfirm({
          title: asked('Block', c, ctx.acct),
          body: 'They can no longer reach you over P2P. You can remove the block later.',
          confirm: 'Block',
          action: identity().inIdentity(() => void identity().p2p.block(c.ik)),
        })
      },
    },
    {
      id: 'p2p_contact_remove',
      title: 'Remove',
      icon: Trash2,
      ...onContact,
      order: 810,
      label: ctx => unnamed(contactOf(ctx)?.state === 'blocked' ? 'Remove block' : 'Remove'),
      dangerFor: ctx => contactOf(ctx)?.state !== 'blocked',
      available: ctx => contactOf(ctx) !== null,
      run: ctx => {
        const c = contactOf(ctx)
        if (!c) return
        if (c.state === 'blocked') {
          void identity().p2p.remove(c.ik)
          return
        }
        ctx.acct.store.getState().askConfirm({
          title: asked('Remove', c, ctx.acct),
          body: 'They stay able to send you a new request.',
          confirm: 'Remove',
          action: identity().inIdentity(() => void identity().p2p.remove(c.ik)),
        })
      },
    },
  ]

  const openContactMenu = (
    x: number,
    y: number,
    c: Contact,
    me: string | null,
    acct = identity().owner
  ) => openActionMenu(x, y, { kind: 'p2p_contact', c, me }, undefined, acct, identity())

  return { actions: p2pContactActions, openContactMenu }
})
export const p2pContactActions = peerContact.actions
