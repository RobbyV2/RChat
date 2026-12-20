import { ops } from '../api/gen'
import { ask, sendTo } from '../asks'
import type { ModerationPlace } from './moderation'

export type StaffNote = {
  id: string | number
  author: string | null
  note: string
  created_at: number
}
export type StaffChannel = { id: string; name: string }
export interface Notes {
  channels?: () => Promise<StaffChannel[]>
  read: (channel: string) => Promise<StaffNote[]>
  write: (channel: string, note: string) => Promise<unknown>
  remove: (channel: string, id: string | number) => Promise<unknown>
  warn: (reason: string) => Promise<unknown>
}

export function notesOf(place: ModerationPlace, who: string): Notes {
  if (place.kind === 'hostedServer') {
    const { account, server } = place
    const path = { name: server, username: who }
    return {
      read: () => sendTo(account, ask.call(ops.list_member_notes, { path })),
      write: (_, note) => sendTo(account, ask.call(ops.add_member_note, { path, body: { note } })),
      remove: (_, id) =>
        sendTo(account, ask.call(ops.delete_member_note, { path: { ...path, id: Number(id) } })),
      warn: reason => sendTo(account, ask.call(ops.warn_member, { path, body: { reason } })),
    }
  }
  const {
    app: { p2pServer: peer },
    room,
  } = place
  return {
    channels: async () => (await peer.noteChannels(room, who)) ?? [],
    read: async ch => (await peer.listNotes(room, who, ch)) ?? [],
    write: (ch, note) => peer.writeNote(room, who, ch, { note }),
    remove: (ch, id) => peer.writeNote(room, who, ch, { remove: String(id) }),
    warn: reason => peer.warnMember(room, who, reason),
  }
}

export const openMemberNotes = (place: ModerationPlace, who: string, warn: boolean) =>
  place.account.store.getState().openDialog({ kind: 'member_notes', place, who, warn })
