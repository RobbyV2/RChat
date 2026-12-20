import { ops, type FeedbackSpan } from '../api/gen'
import { operation, sendTo } from '../asks'
import type { CommandArgDef, RoomCommand } from '../p2p/server/command_runs'
import { errorText } from '../store'
import { defineFeature, notInDms } from './feature'
import type { HostedServer, P2pRoom } from './place'

// The server commands of a place as the palette runs them, the same on both sides: the commands
// that run now, and a run of one in a channel. A run answers the person alone.

export type { CommandArgDef }

export interface PlaceCommand {
  name: string
  description: string
  args: CommandArgDef[]
  // The channels it may run in; null for every channel.
  channels: string[] | null
}

export interface CommandAnswer {
  ok: boolean
  spans?: FeedbackSpan[]
  text: string
  // Its newest post, to open.
  jump: { channel: string; message: string | null } | null
}

export interface CommandsAt {
  side: 'hosted' | 'p2p'
  list: () => Promise<PlaceCommand[]>
  run: (
    name: string,
    channel: string,
    args: Record<string, string>,
    signal?: AbortSignal
  ) => Promise<CommandAnswer>
  // Who a member argument may name: hosted takes a username typed; P2P offers the room's members.
  members: () => { value: string; label: string }[] | null
  channels: () => { value: string; label: string }[]
  open: (jump: NonNullable<CommandAnswer['jump']>) => void
}

const kinds = new Set(['text', 'member', 'channel', 'number', 'choice'])

const hosted = (place: HostedServer): CommandsAt => {
  const { account, server } = place
  const { store } = account
  return {
    side: 'hosted',
    list: async () => {
      const got = await sendTo(account, operation(ops.list_commands, { path: { name: server } }))
      return got.commands.map(c => ({
        name: c.name,
        description: c.description,
        args: c.args.flatMap(a =>
          kinds.has(a.kind)
            ? [
                {
                  name: a.name,
                  required: a.required,
                  kind: a.kind as CommandArgDef['kind'],
                  min: a.min ?? null,
                  max: a.max ?? null,
                  options: a.options,
                },
              ]
            : []
        ),
        channels: c.channels?.map(String) ?? null,
      }))
    },
    run: async (name, channel, args, signal) => {
      try {
        const got = await sendTo(
          account,
          operation(ops.run_command, {
            signal,
            path: { name: server, command: name },
            body: { channel_id: Number(channel), args },
          })
        )
        return {
          ok: true,
          text: got.text,
          spans: got.spans,
          jump: got.jump
            ? {
                channel: String(got.jump.channel_id),
                message: got.jump.message_id === null ? null : String(got.jump.message_id),
              }
            : null,
        }
      } catch (e) {
        return { ok: false, text: errorText(e), jump: null }
      }
    },
    members: () => null,
    channels: () =>
      (store.getState().servers[server]?.channels ?? [])
        .filter(c => c.kind === 'text')
        .map(c => ({ value: String(c.id), label: `#${c.name}` })),
    open: jump => void store.getState().openChannel(server, Number(jump.channel)),
  }
}

const fromRoom = (c: RoomCommand): PlaceCommand => ({
  name: c.name,
  description: c.description,
  args: c.args,
  channels: c.channels,
})

const peer = (place: P2pRoom): CommandsAt => {
  const { app, room } = place
  const view = () => app.useP2p.getState().servers[room]
  return {
    side: 'p2p',
    list: async () => ((await app.p2pServer.commands(room)) ?? []).map(fromRoom),
    run: async (name, channel, args) => {
      try {
        const got = await app.p2pServer.runCommand(room, channel, name, args)
        if (!got) return { ok: false, text: 'Not sent', jump: null }
        return 'refused' in got
          ? { ok: false, text: got.text, jump: null }
          : { ok: true, text: got.text, spans: got.spans, jump: null }
      } catch (e) {
        return { ok: false, text: errorText(e), jump: null }
      }
    },
    members: () =>
      (view()?.members ?? []).map(m => ({ value: m.ik, label: m.name || m.ik.slice(0, 8) })),
    channels: () =>
      (view()?.channels ?? [])
        .filter(c => c.kind === 'text' && !c.gone)
        .map(c => ({ value: c.id, label: `#${c.name}` })),
    open: jump => void app.p2pServer.openChannel(jump.channel),
  }
}

export const commands = defineFeature<CommandsAt>('commands', {
  hostedServer: hosted,
  p2pRoom: peer,
  hostedDm: () => notInDms(),
  p2pDm: () => notInDms(),
})
