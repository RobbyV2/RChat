// Map facade intents to the signed write resolved by the room core. Read only the
// affected register under the room lock, including when another tab has just written.
import { isRecord } from '../../bytes'
import type { Summary } from '../acl/summary'
import type { ServerCommand, ServerResolution } from '../bindings'
import { FILE_KEEP_TEXT } from '../file_expiry'
import { CANT_TEXT } from '../flows'
import { GUEST_MOD_CANT_KICK, GUEST_MOD_CANT_TEXT } from '../guest_mod'
import { permsOf } from '../state'
import { preserveApps } from '../workspace/model'
import { VISITORS_FULL_TEXT } from '../visitors'
import type { ServerCtx } from './context'
import { ServerError } from './types'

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

type Write = Extract<ServerResolution, { Ok: unknown }>['Ok']

// The worker plans changes only. The current identity signs each result in
// order while its room lock is held, and never resumes after stopping.
export async function commitWrites(cx: ServerCtx, room: string, writes: Write[]) {
  let last = ''
  for (const { kind, body } of writes) {
    if (cx.stopped) throw new ServerError('The session ended')
    if (!isRecord(body)) throw new ServerError(CANT_TEXT)
    last = await cx.emitNow(room, kind, () =>
      kind === 'settings' ? preserveApps(cx.sumOf(room).settings, body) : body
    )
  }
  return last
}

export function command(
  cx: ServerCtx,
  room: string,
  request: ServerCommand | ((s: Summary) => ServerCommand),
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
    const result = await cx.deps.node.workers.command('serverCommand', intent, facts)
    if ('Err' in result) {
      const err = result.Err
      throw new ServerError(
        typeof err === 'string'
          ? messages[err]
          : `Enter a whole number from 0 to ${err.voiceLimit.max}.`
      )
    }
    return commitWrites(cx, room, [result.Ok])
  })
}
