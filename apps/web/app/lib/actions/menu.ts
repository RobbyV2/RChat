import { useSyncExternalStore } from 'react'
import { keyHintOf } from '../key_hints'
import { guestPostingStatus } from '../guest_chat'
import { channelChoices } from '../channel_feed/choices'
import { channelAccess } from '../channel_feed/updates'
import { openPaletteAt } from '../palette_store'
import { useStore } from 'zustand'
import { useAccount } from '../client/react'
import { client } from '../client/client'
import type { ContextMenuItem, ContextMenuOptions, ContextMenuState } from '../store_types'
import { ctxFor, refreshCtx } from './ctx'
import {
  actionById,
  actionsVersion,
  guardAction,
  isAvailable,
  labelOf,
  runAction,
  subscribeActions,
  targetActions,
} from './registry'
import {
  askable,
  confirmThenRun,
  dangerOf,
  expansionsOf,
  iconOf,
  runExpansion,
  valueSteps,
} from './steps'
import type { Action, ActionCtx, Target } from './types'

const picked = (a: Action, ctx: ActionCtx): Pick<ContextMenuItem, 'action' | 'submenu'> => {
  if (a.menuRun)
    return {
      action: () => void runAction(a.id, ctx, {}, true),
    }
  const steps = valueSteps(a)
  const [step] = steps
  if (!step) return { action: () => void confirmThenRun(a, ctx, {}) }
  if (step.kind !== 'choice' || steps.length > 1 || step.optional)
    return { action: () => openPaletteAt(a.id, ctx.target, ctx.acct, undefined, ctx) }
  return {
    submenu: step.choices(ctx, '').map(c => ({
      label: c.label,
      subtitle: c.subtitle,
      wrap: c.wrap,
      danger: c.danger,
      disabled: c.disabled,
      icon: c.icon,
      swatch: c.swatch,
      checked: c.checked,
      radio: c.radio,
      action: () => void confirmThenRun(a, ctx, { [step.name]: c.value }),
    })),
  }
}

const rowOf = (a: Action, ctx: ActionCtx): ContextMenuItem => ({
  label: labelOf(a, ctx),
  subtitle: a.subtitle?.(ctx),
  wrap: a.wrap,
  danger: dangerOf(a, ctx),
  disabled: a.disabled?.(ctx),
  icon: iconOf(a, ctx),
  checked: a.checked?.(ctx),
  radio: a.radio,
  hint: keyHintOf(a.id),
  ...picked(a, ctx),
})

interface Built {
  id: string
  item: ContextMenuItem
}

const rows = (a: Action, ctx: ActionCtx): Built[] => {
  const why = a.unavailable?.(ctx)
  if (why)
    return [
      {
        id: a.id,
        item: {
          label: labelOf(a, ctx),
          icon: iconOf(a, ctx),
          disabled: true,
          subtitle: why,
          wrap: true,
        },
      },
    ]
  if (!a.expand) {
    if (a.menuRun || askable(a, ctx)) return [{ id: a.id, item: rowOf(a, ctx) }]
    // A choice with nothing to pick keeps its row, open to its dimmed choices, when the action
    // says it is disabled.
    if (valueSteps(a).length !== 1 || !a.disabled?.(ctx)) return []
    const item = rowOf(a, ctx)
    return item.submenu?.length ? [{ id: a.id, item: { ...item, disabled: false } }] : []
  }
  const disabled = a.disabled?.(ctx)
  return expansionsOf(a, ctx).map(x => ({
    id: `${a.id}_${x.key}`,
    item: {
      label: x.label,
      subtitle: x.subtitle,
      wrap: x.wrap,
      danger: x.danger ?? a.danger,
      disabled,
      icon: x.icon ?? iconOf(a, ctx),
      checked: x.checked,
      radio: x.radio,
      action: () => void runExpansion(a, ctx, x.key),
    },
  }))
}

const menuRows = (ctx: ActionCtx) =>
  targetActions(ctx).flatMap(a => (a.menu === false ? [] : guardAction(a, () => rows(a, ctx), [])))

export const menuItems = (ctx: ActionCtx): ContextMenuItem[] => menuRows(ctx).map(r => r.item)

export const itemFor = (id: string, ctx: ActionCtx): ContextMenuItem | null => {
  const a = actionById(id, ctx)
  return a && isAvailable(a, ctx) ? (guardAction(a, () => rows(a, ctx), [])[0]?.item ?? null) : null
}

// The rows `ids` of a target's menu that it has now, in that order: what a message's toolbar adds
// while Shift is held.
export const actionRows = (
  ids: readonly string[],
  target: Target,
  acct = client.shown(),
  identity?: ActionCtx['identity']
): ContextMenuItem[] => {
  const ctx = ctxFor(acct.store.getState(), target, 'bar', acct, identity)
  return ids.flatMap(id => {
    const item = itemFor(id, ctx)
    return item && item.icon && item.action && !item.submenu ? [item] : []
  })
}

const idsOf = (built: Built[]) =>
  JSON.stringify(
    built.map(r => [r.id, !!r.item.disabled, r.item.disabled ? r.item.subtitle : null])
  )

// Puts a menu on screen for `acct`. The one place that makes an open menu: its rows are the
// registry's.
const show = (
  acct: ActionCtx['acct'],
  x: number,
  y: number,
  items: ContextMenuItem[],
  opts: ContextMenuOptions
) => acct.store.setState({ contextMenu: { ...opts, x, y, items } as ContextMenuState })

let live: { ctx: ActionCtx; menu: ContextMenuState | null; ids: string } | null = null

let unwatch: (() => void) | null = null
const clearLive = () => {
  unwatch?.()
  unwatch = null
  live = null
}

// Whether the menu of `target` has a row now, as the store and the registry change; none for
// no target. A button that opens the menu shows only while it does.
export const useHasMenu = (target: Target | null) => {
  useSyncExternalStore(subscribeActions, actionsVersion, actionsVersion)
  const acct = useAccount()
  return useStore(
    acct.store,
    s => target !== null && menuRows(ctxFor(s, target, 'menu', acct)).length > 0
  )
}

// Whether `menu` is the open action menu, which follows the registry by itself.
export const isActionMenu = (menu: ContextMenuState | null) => menu !== null && live?.menu === menu

// Keep the channel's Feed action current without loading history or requesting access.
function watchChannelFeed({ acct, target }: ActionCtx) {
  if (target.kind !== 'channel' || target.channel.kind !== 'text') return
  const access = channelAccess(acct, [{ server: target.server, channel: target.channel.id }])
  let previous = access.get()
  const offAccess = access.subscribe(() => {
    const next = access.get()
    if (next === previous) return
    previous = next
    refreshOpenMenu()
  })
  const offChoices = channelChoices(acct).subscribe(refreshOpenMenu)
  return () => {
    offAccess()
    offChoices()
  }
}

export const openActionMenu = (
  x: number,
  y: number,
  target: Target,
  opts: ContextMenuOptions = {},
  acct = client.shown(),
  identity?: ActionCtx['identity']
) => {
  if (identity) acct.identities.show(identity)
  const st = acct.store.getState()
  const ctx = ctxFor(st, target, 'menu', acct, identity)
  const built = menuRows(ctx)
  if (!built.length) return
  const items = built.map(r => r.item)
  show(acct, x, y, items, opts)
  clearLive()
  const menu = acct.store.getState().contextMenu
  if (!menu) return
  live = { ctx, menu, ids: idsOf(built) }
  const off = acct.store.subscribe((state, previous) => {
    if (live?.ctx.acct !== acct) return
    if (state.contextMenu !== live.menu) {
      clearLive()
      return
    }
    if (
      state.settings !== previous.settings ||
      state.accountRules !== previous.accountRules ||
      state.settingsLoaded !== previous.settingsLoaded
    ) {
      refreshOpenMenu()
      return
    }
    if (ctx.target.kind !== 'message') return
    const channel = ctx.message?.channel_id ?? null
    if (
      guestPostingStatus(state, ctx.server, channel) !==
      guestPostingStatus(previous, ctx.server, channel)
    )
      refreshOpenMenu()
  })
  const offClient = client.subscribe(() => {
    if (live?.ctx.acct === acct && !client.live().includes(acct)) clearLive()
  })
  const room = target.kind === 'p2p_channel' && target.ch.kind === 'voice' ? target.v.id : null
  const offFeed = watchChannelFeed(ctx)
  const reply =
    target.kind === 'private_reply' || target.kind === 'mail_rows' ? target.lifetime : null
  reply?.addEventListener('abort', refreshOpenMenu)
  const offVoice =
    room === null
      ? undefined
      : ctx.identity?.useP2p.subscribe((state, previous) => {
          if (state.servers[room] !== previous.servers[room] || state.voice !== previous.voice)
            refreshOpenMenu()
        })
  unwatch = () => {
    off()
    offClient()
    offFeed?.()
    offVoice?.()
    reply?.removeEventListener('abort', refreshOpenMenu)
  }
}

// One action's choices as a menu of their own, as its submenu shows them (a row's Roles button).
export const openChoiceMenu = (
  x: number,
  y: number,
  id: string,
  target: Target,
  opts: ContextMenuOptions = {},
  acct = client.shown(),
  identity?: ActionCtx['identity']
) => {
  if (identity) acct.identities.show(identity)
  const st = acct.store.getState()
  const ctx = ctxFor(st, target, 'menu', acct, identity)
  const items = itemFor(id, ctx)?.submenu
  if (items?.length) show(acct, x, y, items, opts)
}

// What a button for the action `id` on `target` does when pressed at a point: runs the action, or
// shows its choices as a menu there, as the action is at the press. Null while it isn't
// available.
export const actionPress = (
  id: string,
  target: Target,
  acct = client.shown(),
  identity?: ActionCtx['identity']
): ((x: number, y: number) => void) | null => {
  const now = () => itemFor(id, ctxFor(acct.store.getState(), target, 'menu', acct, identity))
  const item = now()
  if (!item || item.disabled) return null
  return (x, y) => {
    const at = now()
    if (!at || at.disabled) return
    if (at.submenu?.length) openChoiceMenu(x, y, id, target, {}, acct, identity)
    else at.action?.()
  }
}

// An open action menu (or sheet) follows actions defined or removed while it shows, and keeps
// its state while its rows stay the same.
const refreshOpenMenu = () => {
  const open = live
  if (!open) return
  const { acct } = open.ctx
  const menu = acct.store.getState().contextMenu
  if (!menu || menu !== open.menu) return
  const ctx = refreshCtx(open.ctx)
  const built = ctx ? menuRows(ctx) : []
  if (!ctx || !built.length) {
    acct.store.getState().closeContextMenu()
    return
  }
  const ids = idsOf(built)
  if (ids === open.ids) return
  const next = { ...menu, items: built.map(r => r.item) }
  live = { ctx, menu: next, ids }
  acct.store.setState({ contextMenu: next })
}

subscribeActions(refreshOpenMenu)
