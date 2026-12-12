import { Command } from 'lucide-react'
import { hereRequests } from '../here_requests'
import type { ComposerList } from '../place/composer'
import { placeLinkPath } from '../message_links'
import { notAName, unnamed } from '../names'
import { openHereRequest } from '../palette_store'
import { viewKey } from '../view'
import { currentList } from './ctx'
import { copyTarget } from './place_links'
import type { Action, ActionCtx } from './types'

const channel = ['here_send', 'here_topic', 'here_slowmode', 'here_disappearing', 'here_invite']
const server = ['here_channel', 'here_people']
const row = ['here_reply', 'here_edit', 'here_react', 'here_pin', 'here_thread']
const dm = ['here_send']

function targetOf(
  ctx: ActionCtx
): { ids: string[]; focused: string | null; list?: ComposerList } | null {
  const { target } = ctx
  if (target.kind === 'message')
    return (target.list === currentList(ctx.s) ||
      (ctx.s.view && target.list === viewKey(ctx.s.view))) &&
      !ctx.acct.identities.coversView()
      ? {
          ids: row,
          focused: String(target.message.id),
          list: target.list.startsWith('t') ? 'thread' : 'main',
        }
      : null
  if (target.kind === 'p2p_message') {
    const chat = ctx.identity?.useP2p.getState().chat
    const at = target.chat.place
    return at && chat && chat.room === at.room && (chat.ch ?? null) === at.ch
      ? {
          ids: row,
          focused: target.p.id,
          list: target.chat.draftKey.includes('#') ? 'thread' : 'main',
        }
      : null
  }
  const kind =
    target.kind === 'server' || target.kind === 'p2p_server'
      ? 'server'
      : target.kind === 'channel' || target.kind === 'p2p_channel'
        ? 'channel'
        : target.kind === 'dm' || target.kind === 'p2p_contact'
          ? 'dm'
          : null
  if (!kind) return null
  const where = copyTarget(ctx, kind)
  if (!where) return null
  const here = copyTarget({ ...ctx, target: { kind: 'none' } }, kind)
  const active =
    here &&
    placeLinkPath(here) === placeLinkPath(where) &&
    (where.kind === 'peer'
      ? ctx.acct.identities.coversView()
      : !ctx.s.home && !ctx.acct.identities.coversView())
  return active
    ? { ids: kind === 'server' ? server : kind === 'channel' ? channel : dm, focused: null }
    : null
}

const requestsAt = (ctx: ActionCtx) => {
  const at = targetOf(ctx)
  return at ? hereRequests(ctx.acct, at.focused, at.list).filter(r => at.ids.includes(r.id)) : []
}
const targets = [
  'server',
  'channel',
  'dm',
  'message',
  'p2p_server',
  'p2p_channel',
  'p2p_contact',
  'p2p_message',
] as const

export const hereActions: Action[] = [
  {
    id: 'target_requests',
    title: 'Commands',
    label: ctx =>
      ctx.target.kind === 'message' || ctx.target.kind === 'p2p_message'
        ? unnamed('Message commands')
        : unnamed('Commands here'),
    icon: Command,
    scope: 'global',
    targets,
    order: 540,
    available: ctx => ctx.via === 'menu' && targetOf(ctx) !== null,
    args: [
      {
        kind: 'choice',
        name: 'request',
        prompt: 'Choose a command',
        choices: ctx =>
          requestsAt(ctx).map(r => ({ value: r.key, label: notAName(r.title), icon: r.icon })),
      },
    ],
    run: (ctx, { request }) => {
      const entry = requestsAt(ctx).find(r => r.key === request)
      if (entry) openHereRequest(ctx.acct, entry)
    },
  },
]
