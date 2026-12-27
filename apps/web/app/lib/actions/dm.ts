// A DM's menu, in the sidebar and on Home's pinned DMs. Marking read, muting and closing are the
// open place's commands (place.ts), and adding or blocking the other person are member actions.

import { ask, sendTo } from '../asks'
import { ArrowDownUp, AtSign, ExternalLink, ListFilter, Lock, PinOff, Timer, X } from 'lucide-react'
import { TIMER_CHOICES, hostedTimerKey, p2pTimerKey, timerFor, timerLabel } from '../disappearing'
import type { ArgStep } from './types'
import { DM_SORTS, clearDmFilters, dmListPrefs, filtersOn, type DmListPrefs } from '../dm_list'
import type { NotifyScope } from '../notify'
import { copyText } from '../clipboard'
import type { DmSummary } from '../types'
import {
  EARLIER_ACTION,
  EARLIER_CONFIRM,
  SEAL_LABEL,
  dmPlace,
  hostedDmSeal,
  p2pSeal,
  sealReasonText,
  storeRegister,
  type SealPlace,
  type SealState,
} from '../sealing'
import { dmRoomId } from '../p2p/dm'
import { client } from '../client/client'
import { signedIn } from './global'
import { notifySettings } from './notify'
import { peerDmScope } from './place'
import type { Action, ActionCtx } from './types'
import { unnamed, notAName } from '../names'
import { ops } from '../api/gen'

const dmAt = ({ s, target }: ActionCtx, where: 'sidebar' | 'home' | null): DmSummary | null =>
  signedIn(s) && target.kind === 'dm' && (where === null || target.where === where)
    ? target.dm
    : null

const notifyScope = (ctx: ActionCtx): NotifyScope | null => {
  const dm = dmAt(ctx, 'sidebar')
  return dm && { kind: 'dm', id: dm.id }
}

const onDm = { scope: 'dm', targets: ['dm'] } as const

const peerList = (ctx: ActionCtx) =>
  ctx.target.kind === 'dm_list' && ctx.target.peer ? ctx.identity : null
const listPrefs = (ctx: ActionCtx) =>
  dmListPrefs(peerList(ctx)?.useP2p.getState().layout ?? ctx.s.layout)
const changeList = (ctx: ActionCtx, patch: Partial<DmListPrefs>) => {
  if (ctx.target.kind === 'dm_list' && ctx.target.peer) peerList(ctx)?.p2pRail.setDmList(patch)
  else ctx.acct.store.getState().setDmList(patch)
}

// The DM list's sort and filter button shows these as its menu, with the list's own short labels;
// the palette lists them by their titles.
const onList = (ctx: ActionCtx) => ctx.target.kind === 'dm_list'

const forList = { scope: 'dm', targets: ['dm_list'] } as const

const SORT_TITLES: Record<DmListPrefs['sort'], string> = {
  recent: 'Sort DMs by recent activity',
  oldest: 'Sort DMs by oldest activity',
  name: 'Sort DMs by name',
  custom: 'Sort DMs in custom order',
}

const LIST_KEYWORDS = ['direct messages', 'sort', 'order', 'filter']

const sortActions: Action[] = DM_SORTS.map(({ sort, label }) => ({
  id: `dms_sort_${sort}`,
  title: SORT_TITLES[sort],
  label: ctx => notAName(onList(ctx) ? label : SORT_TITLES[sort]),
  subtitle: ctx => (onList(ctx) && sort === 'custom' ? 'Drag to reorder' : undefined),
  ...forList,
  icon: ArrowDownUp,
  keywords: LIST_KEYWORDS,
  radio: true,
  checked: ctx => listPrefs(ctx).sort === sort,
  available: ctx => signedIn(ctx.s) && (onList(ctx) || listPrefs(ctx).sort !== sort),
  run: ctx => changeList(ctx, { sort }),
}))

const toggle = (
  key: 'friends' | 'unread' | 'unreadTop',
  row: string,
  title: string,
  off: string
): Action => ({
  id: `dms_${key === 'unreadTop' ? 'unread_top' : `${key}_only`}`,
  title,
  label: ctx => notAName(onList(ctx) ? row : listPrefs(ctx)[key] ? off : title),
  ...forList,
  icon: ListFilter,
  keywords: LIST_KEYWORDS,
  checked: ctx => listPrefs(ctx)[key],
  available: ctx => signedIn(ctx.s),
  run: ctx => changeList(ctx, { [key]: !listPrefs(ctx)[key] }),
})

export const dmListActions: Action[] = [
  ...sortActions,
  toggle('unreadTop', 'Unread on top', 'Show unread DMs on top', 'Stop showing unread DMs on top'),
  toggle('friends', 'Friends only', 'Show only DMs with friends', 'Show DMs with everyone'),
  toggle('unread', 'Unread only', 'Show only unread DMs', 'Show read DMs too'),
  {
    id: 'dms_clear_filters',
    title: 'Clear DM filters',
    label: ctx => unnamed(onList(ctx) ? 'Clear filters' : 'Clear DM filters'),
    ...forList,
    icon: ListFilter,
    iconFor: ctx => (onList(ctx) ? X : ListFilter),
    keywords: LIST_KEYWORDS,
    available: ctx => signedIn(ctx.s) && filtersOn(listPrefs(ctx)) > 0,
    run: ctx => changeList(ctx, clearDmFilters(listPrefs(ctx))),
  },
]

// How long new messages in a DM stay: a choice over the timers, the current one checked.
export const timerStep = (current: (ctx: ActionCtx) => number): ArgStep => ({
  kind: 'choice',
  name: 'value',
  prompt: 'Disappear after',
  choices: ctx =>
    TIMER_CHOICES.map(c => ({
      value: String(c.value),
      label: notAName(c.label),
      radio: true,
      checked: c.value === current(ctx),
    })),
})

// A conversation's own rows, hosted DM or P2P contact: pinning it, its timer and "Encrypt
// stored messages". Either participant switches the encryption, as the site allows.
interface ConversationAt {
  pinned: boolean
  // Null where the row can't pin it (a hosted DM off the sidebar).
  pin: ((on: boolean) => void) | null
  timerKey: string | null
  seal: {
    state: SealState
    place: SealPlace
    set(on: boolean): void
    earlier(): void
  } | null
}

const hostedConversation = (ctx: ActionCtx): ConversationAt | null => {
  const { s, acct, target } = ctx
  if (target.kind === 'p2p_contact') return null
  const home = target.kind === 'dm' && target.where === 'home'
  const dm = signedIn(s) ? (target.kind === 'dm' ? target.dm : ctx.dm) : null
  if (!dm) return null
  const store = () => acct.store.getState()
  const seal = target.kind === 'dm' && !home ? hostedDmSeal(dm.seal, s.settings) : null
  return {
    pinned: s.layout.dmPinned.includes(dm.id),
    pin: target.kind === 'dm' ? on => (on ? store().pinDm(dm.id) : store().unpinDm(dm.id)) : null,
    timerKey: home ? null : hostedTimerKey(dm.id),
    seal: seal && {
      state: seal,
      place: 'hosted',
      set: on =>
        void sendTo(acct, ask.call(ops.put_dm_seal, { path: { id: dm.id }, body: { on } })).catch(
          acct.lifetime.inSession((e: Error) => store().setError(e.message))
        ),
      earlier: () => store().openDialog({ kind: 'seal_earlier', place: dmPlace(dm.id) }),
    },
  }
}

const peerConversation = (ctx: ActionCtx): ConversationAt | null => {
  const { target, identity: app } = ctx
  if (target.kind !== 'p2p_contact' || !app || !target.me) return null
  const st = app.useP2p.getState()
  const c = st.contacts.find(x => x.ik === target.c.ik)
  if (c?.state !== 'mutual') return null
  const room = dmRoomId(target.me, c.ik)
  const store = st.rooms[room]?.store
  const state = p2pSeal({
    store,
    siteForced: st.seal.everything,
    deviceKey: st.seal.available,
    allowed: true,
  })
  const shared = storeRegister(store).on
  return {
    pinned: !!st.layout.peerPinned?.includes(room),
    pin: on => app.p2pRail.pinConversation(c.ik, on),
    timerKey: p2pTimerKey(room),
    seal: {
      state,
      place: 'p2p',
      set: on => void app.p2pDm.setStore(room, on),
      earlier: () =>
        ctx.acct.store.getState().askConfirm({
          title: EARLIER_ACTION,
          body: EARLIER_CONFIRM,
          confirm: 'Encrypt',
          action: app.inIdentity(() =>
            shared ? void app.p2pDm.setStore(room, true, true) : app.p2pDm.sealEarlierHere(room)
          ),
        }),
    },
  }
}

const conversationOf = (ctx: ActionCtx) => hostedConversation(ctx) ?? peerConversation(ctx)

const timerOf = (ctx: ActionCtx) => {
  const key = conversationOf(ctx)?.timerKey
  return key ? timerFor(ctx.s.dmTimers, key) : 0
}

const onConversation = { scope: 'dm', targets: ['dm', 'p2p_contact'] } as const

const conversationActions: Action[] = [
  {
    id: 'dm_pin',
    title: 'Pin DM',
    ...onConversation,
    order: 300,
    available: ctx => {
      const at = conversationOf(ctx)
      const sidebar = ctx.target.kind !== 'dm' || ctx.target.where === 'sidebar'
      return !!at?.pin && sidebar && !at.pinned
    },
    run: ctx => conversationOf(ctx)?.pin?.(true),
  },
  {
    id: 'dm_unpin',
    title: 'Unpin DM',
    icon: PinOff,
    ...onConversation,
    order: 300,
    available: ctx => {
      const at = conversationOf(ctx)
      return !!at?.pin && at.pinned
    },
    run: ctx => conversationOf(ctx)?.pin?.(false),
  },
  {
    id: 'disappearing_timer',
    title: 'Disappearing messages',
    icon: Timer,
    ...onConversation,
    order: 470,
    keywords: ['disappear', 'timer', 'expire', 'ephemeral'],
    args: [timerStep(timerOf)],
    available: ctx => !!conversationOf(ctx)?.timerKey,
    subtitle: ctx => timerLabel(timerOf(ctx)),
    run: (ctx, { value }) => {
      const key = conversationOf(ctx)?.timerKey
      if (key) ctx.acct.store.getState().setDmTimer(key, Number(value))
    },
  },
  {
    id: 'dm_seal',
    title: SEAL_LABEL,
    icon: Lock,
    ...onConversation,
    order: 600,
    keywords: ['encrypt', 'storage'],
    available: ctx => !!conversationOf(ctx)?.seal,
    checked: ctx => conversationOf(ctx)?.seal?.state.on ?? false,
    disabled: ctx => !(conversationOf(ctx)?.seal?.state.available ?? false),
    subtitle: ctx => {
      const seal = conversationOf(ctx)?.seal
      return (seal && sealReasonText(seal.state, seal.place)) ?? undefined
    },
    run: ctx => {
      const seal = conversationOf(ctx)?.seal
      if (seal?.state.available) seal.set(!seal.state.on)
    },
  },
  {
    id: 'dm_seal_earlier',
    title: EARLIER_ACTION,
    icon: Lock,
    ...onConversation,
    order: 610,
    keywords: ['encrypt', 'storage'],
    available: ctx => {
      const seal = conversationOf(ctx)?.seal
      return !!seal?.state.on && seal.state.reason !== 'permission'
    },
    run: ctx => conversationOf(ctx)?.seal?.earlier(),
  },
]

export const dmActions: Action[] = [
  {
    id: 'apps.dm',
    title: 'DM apps',
    ...onDm,
    order: 120,
    keywords: ['workspace', 'forms', 'sheets', 'documents'],
    available: ({ s, dm }) =>
      !!dm &&
      !dm.closed &&
      !!s.me &&
      !s.guest &&
      (s.settings.workspace_apps === true || s.instance?.features?.workspace_apps === true),
    run: ({ s, dm }) => {
      if (dm) s.openDialog({ kind: 'app_preview', server: '', workspace: true, dm: dm.id })
    },
  },
  {
    id: 'dm_open',
    title: 'Open',
    icon: ExternalLink,
    ...onDm,
    order: 100,
    available: ctx => dmAt(ctx, 'home') !== null,
    run: ({ acct, dm }) => {
      if (!dm || (client.shown() !== acct && !client.show(acct))) return
      void acct.store.getState().openDm(dm.id)
    },
  },
  notifySettings('dm_notify', 'dm', ['dm', 'p2p_contact'], ctx =>
    ctx.target.kind === 'p2p_contact' ? peerDmScope(ctx) : notifyScope(ctx)
  ),
  ...conversationActions,
  {
    id: 'dm_copy_id',
    title: 'Copy DM ID',
    ...onDm,
    order: 930,
    available: ctx => dmAt(ctx, 'sidebar') !== null,
    run: ({ dm }) => {
      if (dm) void copyText(String(dm.id))
    },
  },
  {
    id: 'dm_copy_user_id',
    title: 'Copy User ID',
    icon: AtSign,
    ...onDm,
    order: 940,
    available: ctx => dmAt(ctx, 'sidebar') !== null,
    run: ({ dm }) => {
      if (dm) void copyText(dm.other.username)
    },
  },
]
