import { Pause, Play } from 'lucide-react'
import { PAUSE_CHOICES } from '../invite_rules'
import { notAName } from '../names'
import { featureAt, isUnsupported } from '../place/feature'
import { invites as invitesFeature, type Invites } from '../place/invites'
import type { Place } from '../place/place'
import type { Action, ActionCtx, ArgStep, Target } from './types'

// Pausing and resuming a server's or a room's invites, from its menu and the palette.

const pauseStep: ArgStep = {
  kind: 'choice',
  name: 'value',
  prompt: 'For how long',
  choices: () =>
    PAUSE_CHOICES.map(({ label, hours }) => ({
      value: hours === null ? 'indefinite' : String(hours),
      label: notAName(label),
    })),
}

// The pause and resume actions of `prefix` (`server` or `p2p_server`) for the place a menu is on.
export const pauseActions = (
  prefix: string,
  scope: Action['scope'],
  targets: readonly Target['kind'][],
  placeOf: (ctx: ActionCtx) => Place | null
): Action[] => {
  const of = (ctx: ActionCtx): Invites | null => {
    const place = placeOf(ctx)
    const here = place ? featureAt(invitesFeature, place) : null
    return here && !isUnsupported(here) ? here : null
  }
  const state = (ctx: ActionCtx) => of(ctx)?.state.get() ?? null
  return [
    {
      id: `${prefix}_pause_invites`,
      title: 'Pause Invites',
      icon: Pause,
      danger: true,
      scope,
      targets,
      order: 230,
      args: [pauseStep],
      available: ctx => {
        const s = state(ctx)
        return !!s?.canPause && s.paused === null
      },
      run: async (ctx, { value }) => {
        const error = await of(ctx)?.pause(value === 'indefinite' ? null : Number(value))
        if (error) ctx.s.showToast(error)
      },
    },
    {
      id: `${prefix}_resume_invites`,
      title: 'Resume Invites',
      icon: Play,
      scope,
      targets,
      order: 231,
      available: ctx => {
        const s = state(ctx)
        return !!s?.canPause && s.paused !== null
      },
      run: async ctx => {
        const error = await of(ctx)?.resume()
        if (error) ctx.s.showToast(error)
      },
    },
  ]
}
