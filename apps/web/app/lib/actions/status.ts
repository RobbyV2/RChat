import { CircleDot } from 'lucide-react'
import { notAName, unnamed } from '../names'
import { featureAt, isUnsupported } from '../place/feature'
import type { Place } from '../place/place'
import { status as statusFeature, type Status } from '../place/status'
import {
  FORCED_ONLINE,
  FORCED_ONLINE_NOTE,
  STATUS_CHOICES,
  STATUS_LABELS,
  statusChoice,
} from '../place_presence'
import type { Action, ActionCtx, Target } from './types'

// "Your status in this server", from a server's or a room's menu and the palette: follow the
// account's setting, show online, or appear offline there.
export const statusAction = (
  id: string,
  scope: Action['scope'],
  targets: readonly Target['kind'][],
  placeOf: (ctx: ActionCtx) => Place | null
): Action => {
  const of = (ctx: ActionCtx): Status | null => {
    const place = placeOf(ctx)
    const here = place ? featureAt(statusFeature, place) : null
    return here && !isUnsupported(here) ? here : null
  }
  const state = (ctx: ActionCtx) => of(ctx)?.state.get() ?? null
  return {
    id,
    title: 'Your status in this server',
    icon: CircleDot,
    keywords: ['status', 'presence', 'online', 'offline', 'invisible'],
    scope,
    targets,
    order: 131,
    subtitle: ctx => {
      const s = state(ctx)
      if (!s) return undefined
      if (s.forced) return FORCED_ONLINE
      return s.choice === 'default'
        ? `Default (${s.appearOffline ? STATUS_LABELS.offline : STATUS_LABELS.online})`
        : STATUS_LABELS[s.choice]
    },
    args: [
      {
        kind: 'choice',
        name: 'value',
        prompt: 'Your status in this server',
        choices: ctx => {
          const s = state(ctx)
          if (!s) return []
          if (s.forced)
            return [
              {
                value: 'forced',
                label: unnamed(FORCED_ONLINE),
                subtitle: FORCED_ONLINE_NOTE,
                disabled: true,
                wrap: true,
              },
            ]
          return STATUS_CHOICES.map(choice => ({
            value: choice,
            label: notAName(STATUS_LABELS[choice]),
            subtitle:
              choice === 'default'
                ? s.appearOffline
                  ? 'Appear offline, as your account does'
                  : 'Online, as your account is'
                : undefined,
            radio: true,
            checked: s.choice === choice,
          }))
        },
      },
    ],
    available: ctx => state(ctx)?.ready === true,
    disabled: ctx => state(ctx)?.forced === true,
    run: async (ctx, { value }) => {
      const here = of(ctx)
      if (!here || here.state.get().forced) return
      const error = await here.set(statusChoice(value))
      if (error) ctx.s.showToast(error)
    },
  }
}
