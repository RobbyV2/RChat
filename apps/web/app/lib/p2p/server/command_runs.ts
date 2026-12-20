import * as messages from './messages'
import { commandArgs, renderReplies, type AutoEvent } from '../../automation'
import { arr, bool, choice, int, obj, opt, record, str, union, lit } from '../../schema'
import { canView } from '../acl/rules'
import type { Summary } from '../acl/summary'
import type { Docs } from '../automation_docs'
import { chanFactsOf, channelOf, channelsOf, memberOf } from '../state'
import type { ServerCtx } from './context'
import { roomDocs } from './docs'
import { roomName, varsOf } from './post_runs'
import { ServerError } from './types'

// Server commands on a P2P server: the commands of the room's automation docs, and a run of one,
// a `cmd` the member signs in the channel it runs in. Runners take it as the doc's `command`
// event; the member's own device says what the doc's `notify` actions answer, at once.

export const COMMANDS_MAX = 50

const argShape = obj({
  name: str({ min: 1, max: 32 }),
  type: choice('text', 'member', 'channel', 'number', 'choice'),
  required: opt(bool),
  max: opt(int()),
  min: opt(int()),
  options: opt(arr(obj({ label: str() }), { max: 25 })),
})
const scopeRefs = arr(union(obj({ channel: str() }), obj({ category: str() })))
const commandShape = obj({
  channels: opt(union(lit('all'), obj({ only: scopeRefs }), obj({ except: scopeRefs }))),
  type: choice('command'),
  name: str({ min: 1, max: 32 }),
  description: opt(str({ max: 100 })),
  args: opt(arr(argShape, { max: 5 })),
})

// One argument of a command, as the hosted list gives it too.
export interface CommandArgDef {
  name: string
  required: boolean
  kind: 'text' | 'member' | 'channel' | 'number' | 'choice'
  min: number | null
  max: number | null
  options: string[]
}

export interface RoomCommand {
  doc: string
  channels: string[] | null
  body: Record<string, unknown>
  name: string
  description: string
  args: CommandArgDef[]
}

// The commands of the room's docs that apply, by name: the first doc of a name, at most
// COMMANDS_MAX.
export const commandsOf = (
  docs: Docs,
  available: { id: string; category?: string | null }[] = []
): RoomCommand[] => {
  const out = new Map<string, RoomCommand>()
  for (const held of docs.autos) {
    if (held.doc.gone || held.doc.body.enabled === false) continue
    const t = commandShape.parse(held.doc.body.trigger)
    if (!t.ok || out.has(t.value.name)) continue
    const scope = t.value.channels
    const channels =
      !scope || scope === 'all'
        ? null
        : available.flatMap(({ id, category }) => {
            const only = 'only' in scope
            const named = (only ? scope.only : scope.except).some(r =>
              'channel' in r ? id === r.channel : category === r.category
            )
            return named === only ? [id] : []
          })
    out.set(t.value.name, {
      channels,
      doc: held.doc.id,
      body: held.doc.body,
      name: t.value.name,
      description: t.value.description ?? '',
      args: (t.value.args ?? []).map(a => ({
        name: a.name,
        required: a.required ?? false,
        kind: a.type,
        min: a.min ?? null,
        max: a.max ?? null,
        options: (a.options ?? []).map(o => o.label),
      })),
    })
  }
  return [...out.values()].sort((a, b) => (a.name < b.name ? -1 : 1)).slice(0, COMMANDS_MAX)
}

export const roomCommands = async (cx: ServerCtx, room: string) => {
  const docs = await roomDocs(cx, room)
  const s = cx.sumOf(room)
  const facts = chanFactsOf(s)
  const available = channelsOf(s, cx.local.display)
    .filter(c => c.kind === 'text' && canView(facts, cx.me, c.id))
    .map(c => ({ id: c.id, category: s.chcats[c.id]?.cat }))
  return commandsOf(docs, available)
}

export const cmdShape = obj({
  name: str({ min: 1, max: 32 }),
  args: opt(record(str({ max: 2000 }), { max: 5 })),
})
export type CmdContent = { name: string; args: Record<string, string> }

export const cmdOf = (c: unknown): CmdContent | null => {
  const r = cmdShape.parse(c)
  return r.ok ? { name: r.value.name, args: r.value.args ?? {} } : null
}

// Whether the member and channel arguments of `args` are members of the room and channels
// `sender` can view.
export const argsHold = (
  s: Summary,
  sender: string,
  defs: readonly CommandArgDef[],
  args: Record<string, string>
) =>
  defs.every(d => {
    const v = args[d.name]
    if (v === undefined) return true
    if (d.kind === 'member') return memberOf(s, v)?.m === 'join'
    if (d.kind === 'channel') return !!channelOf(s, v) && canView(chanFactsOf(s), sender, v)
    return true
  })

// How the arguments read in templates: members and channels by their names.
export const argsShown = (
  s: Summary,
  name: (ik: string) => string,
  defs: readonly CommandArgDef[],
  args: Record<string, string>
): Record<string, string> =>
  Object.fromEntries(
    defs.flatMap(d => {
      const v = args[d.name]
      if (v === undefined) return []
      if (d.kind === 'member') return [[d.name, name(v)]]
      if (d.kind === 'channel') {
        const c = channelOf(s, v)
        return [[d.name, typeof c?.name === 'string' ? `#${c.name}` : v]]
      }
      return [[d.name, v]]
    })
  )

// The event a run of `command` with `args` in channel `ch` is, as runners will read the `cmd`.
export const commandEvent = (
  s: Summary,
  name: (ik: string) => string,
  me: string,
  ch: string,
  command: RoomCommand,
  args: Record<string, string>,
  at: number
): AutoEvent => {
  const cat = s.chcats[ch]?.cat
  return {
    kind: 'command',
    at,
    channel: ch,
    ...(cat ? { category: cat } : {}),
    member: { name: me },
    command: command.name,
    args,
    argsShown: argsShown(s, name, command.args, args),
  }
}

const notifyTexts = (body: Record<string, unknown>) =>
  (Array.isArray(body.actions) ? body.actions : []).flatMap(a =>
    typeof a === 'object' &&
    a !== null &&
    (a as Record<string, unknown>).type === 'notify' &&
    typeof (a as Record<string, unknown>).text === 'string'
      ? [(a as Record<string, unknown>).text as string]
      : []
  )

export type CommandAnswer =
  ReturnType<typeof renderReplies> | { arg: string; text: string; refused: true }

// Runs `name` in channel `ch` as this device's member with `args`: refused when the arguments
// don't fit or the doc wouldn't fire there (`tried`, the shared rules on the room as it is),
// else a `cmd` is signed and the answer is what the doc's `notify` actions say.
export async function runCommand(
  cx: ServerCtx,
  room: string,
  ch: string,
  name: string,
  given: Record<string, string>,
  tried: (body: unknown, event: AutoEvent) => Promise<{ verdict: { fires: boolean } }>
): Promise<CommandAnswer> {
  const command = (await roomCommands(cx, room)).find(c => c.name === name)
  if (!command) throw new ServerError('No such command')
  const checked = commandArgs(command.body, given)
  if (!('ok' in checked)) return { arg: checked.arg, text: checked.text, refused: true }
  const s = cx.sumOf(room)
  const args = checked.ok
  const wrong = command.args.find(d => !argsHold(s, cx.me, [d], args))
  if (wrong)
    return {
      arg: wrong.name,
      text: wrong.kind === 'member' ? 'No such member' : 'No such channel',
      refused: true,
    }
  const at = Math.floor(cx.clock.now() / 1000)
  const nameOf = (ik: string) => cx.nameOf(ik, room)
  const event = commandEvent(s, nameOf, cx.me, ch, command, args, at)
  if (!(await tried(command.body, event)).verdict.fires)
    return { arg: '', text: "This command can't be used here", refused: true }
  await messages.content(cx, room, 'cmd', {
    name,
    ...(Object.keys(args).length ? { args } : {}),
    ch,
  })
  const vars = varsOf(s, nameOf, roomName(cx, room), cx.me, event)
  return renderReplies(notifyTexts(command.body), vars)
}
