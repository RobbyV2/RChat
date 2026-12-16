import { CalendarDays, CloudRain, PartyPopper, RotateCcw, Snowflake, Sparkles } from 'lucide-react'
import { todayLine } from '../fx/calendar_text'
import type { FxCommands, Weather } from '../fx/commands'
import { eggFor, EGGS, EGG_PHRASES } from '../fx/eggs'
import type { FxTab } from '../fx/tab'
import { isMotionChoice, MOTION_CHOICES, motionLabel } from '../motion/setting'
import { notAName } from '../names'
import { chatKey } from '../p2p/app/store'
import { parseQuery } from '../palette'
import { HostedDm, HostedServer, P2pDm, P2pRoom } from '../place/place'
import { messageServer } from '../selectors'
import { allActions, defineAction, ownsEgg } from './registry'
import type { Action, ActionCtx } from './types'

const toggles = [
  ['seasons', 'Seasonal effects'],
  ['reactions', 'Reaction confetti'],
  ['messages', 'Message effects'],
  ['eggs', 'Easter eggs'],
  ['moments', 'Fun moments'],
] as const

function replayRow({ acct, s, target, identity }: ActionCtx) {
  if (target.kind === 'message') {
    const { message, list } = target
    const server = messageServer(s, message)
    const place =
      message.dm_id !== null
        ? HostedDm.open(acct, message.dm_id)
        : server
          ? HostedServer.open(acct, server)
          : null
    return place && { source: 'hosted' as const, place, message, key: list }
  }
  if (
    target.kind !== 'p2p_message' ||
    !identity ||
    !identity.isCurrent() ||
    identity.owner !== acct
  )
    return null
  const { place, draftKey } = target.chat
  if (!place) return null
  // A thread's rows carry its own draft key, and its list is a place of its own.
  const list = draftKey === chatKey({ room: place.room, ch: place.ch }) ? 'main' : 'thread'
  return {
    source: 'peer' as const,
    key: draftKey,
    message: target.p,
    place:
      place.ch === null
        ? P2pDm.open(identity, place.room, list)
        : P2pRoom.open(identity, place.room, list),
  }
}

// The palette passes its original query on Enter, before selecting a suggestion or
// recording usage. Other modes, argument steps and message searches have no egg path.
export function paletteEgg(query: string, titles: readonly string[]) {
  if (query.length > 256) return null
  const { mode, q } = parseQuery(query)
  if ((mode !== 'commands' && mode !== 'all') || /^[#@*>/$?!]/.test(q)) return null
  return eggFor(q, 'commands', titles)
}

export function registerFxActions(tab: FxTab, commands: FxCommands, openSettings: () => void) {
  const binding = tab.scope()
  if (!binding) throw new Error('Effects need an active account')
  const { account, policy, profile } = binding
  let closed = false
  const owned = (ctx: ActionCtx) =>
    !closed &&
    ctx.acct === account &&
    ctx.mark === profile.session &&
    tab.scope()?.profile === profile &&
    profile.current()
  const master = (ctx: ActionCtx) => owned(ctx) && policy.get().instanceOn && profile.prefs().on
  const settings = {
    scope: 'global',
    group: 'settings',
    icon: Sparkles,
  } as const
  const weather = (effect: Weather, title: string, icon: Action['icon']): Action => ({
    id: `fx.${effect}`,
    title,
    icon,
    scope: 'global',
    available: ctx => master(ctx) && !!tab.host()?.handle.enabled('manual', effect === 'party'),
    run: () => {
      commands.weather(effect)
    },
  })
  const actions: Action[] = [
    {
      ...settings,
      id: 'settings_fun',
      title: 'Settings: Fun effects',
      available: owned,
      run: openSettings,
    },
    {
      ...settings,
      id: 'fx.toggle',
      title: 'Fun effects',
      label: () => notAName(profile.prefs().on ? 'Turn off fun effects' : 'Turn on fun effects'),
      available: ctx => owned(ctx) && policy.get().instanceOn,
      run: () => {
        profile.change({ on: !profile.prefs().on })
      },
    },
    ...toggles.map(([key, title]): Action => ({
      ...settings,
      id: `fx.${key}`,
      title,
      checked: () => profile.prefs()[key],
      available: master,
      run: () => {
        profile.change({ [key]: !profile.prefs()[key] })
      },
    })),
    {
      ...settings,
      id: 'fx.motion',
      title: 'Effects motion',
      available: master,
      subtitle: ({ s }) => motionLabel(s.anim.motion),
      args: [
        {
          kind: 'choice',
          name: 'motion',
          prompt: 'Effects motion',
          choices: ({ s }) =>
            MOTION_CHOICES.map(({ value, label }) => ({
              value,
              label: notAName(label),
              radio: true,
              checked: s.anim.motion === value,
            })),
        },
      ],
      run: (_ctx, { motion }) => {
        if (isMotionChoice(motion)) profile.motion(motion)
      },
    },
    {
      ...settings,
      id: 'fx.reset',
      title: 'Reset effects on this device',
      icon: RotateCcw,
      available: ctx => owned(ctx) && tab.runtime.paused,
      run: () => tab.runtime.reset(),
    },
    {
      ...settings,
      id: 'fx.style',
      title: 'Vintage style',
      label: () =>
        notAName(
          tab.style.read().style === 'standard'
            ? 'Switch to the vintage style'
            : 'Switch to the standard style'
        ),
      available: owned,
      run: () => tab.style.choose(tab.style.read().style === 'standard' ? 'vintage' : 'standard'),
    },
    {
      id: 'fx.today',
      title: "What's on today",
      scope: 'global',
      icon: CalendarDays,
      available: owned,
      run: () => account.store.getState().showToast(todayLine(tab.today())),
    },
    weather('rain', 'Make it rain', CloudRain),
    weather('snow', 'Let it snow', Snowflake),
    weather('party', 'Party mode', PartyPopper),
    {
      id: 'fx.replay',
      title: 'Replay effect',
      scope: 'message',
      icon: Sparkles,
      targets: ['message', 'p2p_message'],
      available: ctx => {
        const row = owned(ctx) && replayRow(ctx)
        return !!row && tab.arrivals.canReplay(row)
      },
      run: ctx => {
        const row = replayRow(ctx)
        if (row) tab.arrivals.replay(row)
      },
    },
  ]
  const hidden = new Map(
    EGGS.map(egg => {
      const action: Action = {
        id: `fx.egg_${egg}`,
        title: EGG_PHRASES[egg][0],
        scope: 'global',
        egg: true,
        available: ctx => owned(ctx) && commands.available(),
        run: () => {
          commands.perform(egg)
        },
      }
      return [egg, action] as const
    })
  )
  const remove = [...actions, ...hidden.values()].map(action => defineAction(action))
  return {
    enter(ctx: ActionCtx, query: string) {
      if (ctx.via !== 'palette' || !owned(ctx)) return false
      const egg = paletteEgg(
        query,
        allActions().map(action => action.title)
      )
      const action = egg && hidden.get(egg)
      if (!action || !ownsEgg(action) || !action.available(ctx)) return false
      void action.run(ctx, {})
      return true
    },
    dispose() {
      if (closed) return
      closed = true
      for (const off of remove) off()
    },
  }
}
