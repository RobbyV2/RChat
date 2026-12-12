import { roomSwitches } from '../../features/parts'
import { resolvedChoices } from '../../features/register'
import { textOnlyChannel } from '../acl/rules'
import type { ServerCtx } from './context'

export function switchesIn(cx: ServerCtx, room: string, ch: string | null) {
  const sum = cx.sumOf(room)
  return roomSwitches(
    resolvedChoices(sum.features),
    cx.deps.ownFeatureChoices?.() ?? null,
    ch === null ? null : (resolvedChoices(sum.channelFeatures?.[ch]) ?? {}),
    ch !== null && textOnlyChannel(sum.rules, sum.channels[ch])
  )
}
