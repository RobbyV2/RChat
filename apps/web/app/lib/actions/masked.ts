import { client } from '../client/client'
import { Eye } from 'lucide-react'
import { hiddenOnScreen, hiddenWords, revealWords, withActionElement } from '../masked_reveal'
import { ctxFor } from './ctx'
import { actionById, isAvailable, runAction } from './registry'
import type { Action, ActionCtx, Target } from './types'

export const REVEAL_ACTION = 'show_masked_text'

// The masked words of the row or option acted on; from the palette itself, those on screen.
const hiddenFor = (ctx: ActionCtx) =>
  ctx.element
    ? hiddenWords(ctx.element)
    : ctx.via === 'palette' && ctx.target.kind === 'none'
      ? hiddenOnScreen()
      : []

// Whether a target's row can show masked text; every kind is listed, so a new one is decided here.
const ROWS: Record<Target['kind'], boolean> = {
  none: false,
  message: true,
  private_reply: false,
  mail_rows: false,
  widget_message: false,
  selection: false,
  member: true,
  server: true,
  folder: true,
  channel: true,
  category: true,
  separator: true,
  role: false,
  dm: true,
  home: false,
  rail_account: true,
  trust: false,
  network: false,
  visited_room: true,
  fed_host: true,
  dm_list: false,
  embed: true,
  timestamp: false,
  file: true,
  picture: false,
  composer: false,
  scheduled: true,
  link: false,
  rich_embed: false,
  inbox: true,
  thread: true,
  card: true,
  call: false,
  p2p_contact: true,
  p2p_server: true,
  p2p_channel: true,
  p2p_member: true,
  p2p_role: true,
  p2p_category: true,
  p2p_separator: true,
  webhook: true,
  out_webhook: true,
  e2ee_device: false,
  e2ee_peer_device: false,
  p2p_message: true,
  p2p_pin_line: true,
  p2p_call: false,
  p2p_badge: true,
  p2p_home: false,
  header: false,
  voice_guest: false,
  p2p_voice_guest: false,
  sign_in: false,
  linked_device: true,
  application_grant: true,
  personal_token: true,
  remembered_device: true,
  account_session: true,
}

export const maskedActions: Action[] = [
  {
    id: REVEAL_ACTION,
    title: 'Show masked text',
    keywords: ['reveal', 'unmask', 'profanity', 'filter', 'censored'],
    icon: Eye,
    scope: 'global',
    targets: (Object.keys(ROWS) as Target['kind'][]).filter(k => ROWS[k]),
    order: 890,
    available: ctx => hiddenFor(ctx).length > 0,
    run: ctx => revealWords(hiddenFor(ctx)),
  },
]

// Alt+Enter in the palette: the action on `el` (the active option) when it shows masked words.
export const revealMasked = (el: Element | null, acct = client.shown()): boolean =>
  withActionElement(el, () => {
    const a = actionById(REVEAL_ACTION)
    const ctx = ctxFor(acct.store.getState(), { kind: 'none' }, 'key', acct)
    if (!el || !a || !isAvailable(a, ctx)) return false
    void runAction(REVEAL_ACTION, ctx)
    return true
  })
