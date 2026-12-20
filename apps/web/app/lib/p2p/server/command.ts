// Map facade intents to the signed write resolved by the room core. Read only the
// affected register under the room lock, including when another tab has just written.
import type { FeatureChoices } from '../../features/state'
import type { P2pMemberListChange } from '../../member_list'
import type { RoomColorsChange } from '../../server_colors'
import type { Summary } from '../acl/summary'
import type { AnnouncementChange } from '../announcements'
import type { IntakeChange } from '../channel_follows'
import { answer, core } from '../core_load'
import { FILE_KEEP_TEXT } from '../file_expiry'
import { CANT_TEXT } from '../flows'
import { GUEST_MOD_CANT_KICK, GUEST_MOD_CANT_TEXT } from '../guest_mod'
import { permsOf, type HistoryVis, type SystemContent } from '../state'
import { VISITORS_FULL_TEXT, type VisitorsChange } from '../visitors'
import type { ServerCtx } from './context'
import { ServerError, type ChannelPatch, type PeerChannelKind } from './types'

type Command =
  | { op: 'guest'; g: string; action: 'pause' | 'mute' | 'unmute' | 'disconnect'; now: number }
  | { op: 'setName'; name: string; color?: number | null }
  | { op: 'setSystem'; system: SystemContent }
  | { op: 'setHistory'; history: HistoryVis }
  | { op: 'setStore'; on: boolean; earlier: boolean }
  | { op: 'setMemberList'; change: P2pMemberListChange }
  | { op: 'setColors'; change: RoomColorsChange }
  | { op: 'setFeatures'; change: FeatureChoices }
  | { op: 'setChannelFeatures'; ch: string; change: FeatureChoices }
  | { op: 'setAnnouncement'; ch: string; change: AnnouncementChange }
  | { op: 'setChannelIntake'; ch: string; change: IntakeChange }
  | { op: 'setVisitors'; change: VisitorsChange }
  | { op: 'setFileKeep'; keep: number }
  | { op: 'setRoleMemory'; memory: boolean }
  | { op: 'setAutomationsPaused'; paused: boolean }
  | {
      op: 'addChannel'
      id: string
      name: string
      pos: number
      kind: PeerChannelKind
      restrict: boolean
      forums: boolean
    }
  | { op: 'editChannel'; ch: string; patch: ChannelPatch; via?: Record<string, unknown> }

const messages = {
  permission: CANT_TEXT,
  unknownGuest: 'Unknown guest',
  guestKick: GUEST_MOD_CANT_KICK,
  guestTimeout: GUEST_MOD_CANT_TEXT,
  fileKeep: FILE_KEEP_TEXT,
  visitorsFull: VISITORS_FULL_TEXT,
  announcement: 'Invalid announcement settings',
  intake: 'Invalid channel posting settings',
  features: 'Invalid feature choices.',
  unknownChannel: 'Unknown channel',
  textOnly: 'Text-only mode is unavailable in this channel.',
  timer: 'Choose a message timer for a text channel',
  voiceOnly: 'Only voice channels have a user limit',
}
type Resolution =
  | { Ok: { kind: string; body: Record<string, unknown> } }
  | { Err: keyof typeof messages | { voiceLimit: { max: number } } }

export function command(
  cx: ServerCtx,
  room: string,
  request: Command | ((s: Summary) => Command),
  register?: (s: Summary) => Record<string, unknown> | undefined | null
) {
  return cx.locked(room, async () => {
    await cx.ensureRt(room).loading
    const s = cx.sumOf(room)
    const intent = typeof request === 'function' ? request(s) : request
    const facts = {
      rules: s.rules,
      perms: permsOf(s, cx.me),
      owner: s.owners.includes(cx.me),
      joined: s.members[cx.me]?.m === 'join',
      admins: s.members[cx.me]?.admin?.adm === true,
      nameMax: cx.local.server.nameMax,
      voiceMax:
        intent.op === 'editChannel' && intent.patch.userLimit !== undefined
          ? cx.deps.voiceUserLimitMax?.()
          : undefined,
      current: register?.(s),
      channel: 'ch' in intent ? s.channels[intent.ch] : undefined,
    }
    const result = answer<Resolution>(
      core().serverCommand(JSON.stringify(intent), JSON.stringify(facts))
    )
    if ('Err' in result) {
      const err = result.Err
      throw new ServerError(
        typeof err === 'string'
          ? messages[err]
          : `Enter a whole number from 0 to ${err.voiceLimit.max}.`
      )
    }
    const { kind, body } = result.Ok
    return cx.emitNow(room, kind, () => body)
  })
}
