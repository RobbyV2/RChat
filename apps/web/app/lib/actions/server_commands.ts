import { SquareTerminal } from 'lucide-react'
import type { AccountSession } from '../client/session'
import { notAName, p2pName } from '../names'
import { markedLabelsOf } from './ctx'
import type { P2pApp } from '../p2p/app/runtime'
import type { CommandArgDef, CommandsAt, PlaceCommand } from '../place/commands'
import type { Action, Args, ArgStep } from './types'

// The palette actions of a place's server commands: one per command, available to the account
// that opened the place while one of the command's channels is on screen, its arguments asked
// as steps.

const safe = (s: string) => s.replace(/[^\w-]/g, '-')

const NUMBER = /^-?\d+$/

// The step that asks argument `a`.
export const stepOf = (a: CommandArgDef, at: CommandsAt): ArgStep => {
  const prompt = a.required ? a.name : `${a.name} (optional)`
  switch (a.kind) {
    case 'choice':
      return {
        kind: 'choice',
        optional: !a.required,
        name: a.name,
        prompt,
        choices: () => a.options.map(o => ({ value: o, label: notAName(o) })),
      }
    case 'channel':
      return {
        kind: 'choice',
        optional: !a.required,
        name: a.name,
        prompt,
        choices: () => at.channels().map(c => ({ value: c.value, label: notAName(c.label) })),
      }
    case 'member': {
      const members = at.members()
      return members
        ? {
            kind: 'choice',
            optional: !a.required,
            name: a.name,
            prompt,
            choices: ctx => {
              const say = markedLabelsOf(ctx)
              return members.map(m => ({
                value: m.value,
                label: say(p2pName(m.label)),
                name: true,
              }))
            },
          }
        : {
            kind: 'text',
            valueKind: 'user',
            log: 'keep',
            name: a.name,
            prompt: a.required ? 'Username' : 'Username (optional)',
            check: t => (a.required && !t.trim() ? 'Type a username' : null),
          }
    }
    case 'number':
      return {
        kind: 'text',
        valueKind: 'number',
        log: 'keep',
        name: a.name,
        prompt,
        check: t => {
          if (!t.trim()) return a.required ? 'Type a number' : null
          if (!NUMBER.test(t.trim())) return 'Type a whole number'
          const n = Number(t.trim())
          if ((a.min !== null && n < a.min) || (a.max !== null && n > a.max))
            return `From ${a.min ?? ''} to ${a.max ?? ''}`
          return null
        },
      }
    case 'text':
      return {
        kind: 'text',
        log: 'hide',
        name: a.name,
        prompt,
        check: t =>
          a.required && !t.trim()
            ? 'Type something'
            : a.max !== null && [...t.trim()].length > a.max
              ? `At most ${a.max} characters`
              : null,
      }
  }
}

// The arguments as a run sends them: empty ones left out, member names without their `@`.
export const sentArgs = (c: PlaceCommand, args: Args): Record<string, string> =>
  Object.fromEntries(
    c.args.flatMap(a => {
      const v = (args[a.name] ?? '').trim()
      if (!v) return []
      return [[a.name, a.kind === 'member' ? v.replace(/^@+/, '') : v]]
    })
  )

export interface CommandHere {
  acct: AccountSession
  at: CommandsAt
  place: string
  server: string
  channel: string
  // Whether the place and channel are still the ones on screen.
  here: () => boolean
  peer?: P2pApp
}

// The palette action of command `c` in `h`'s place and channel.
export const commandAction = (c: PlaceCommand, h: CommandHere): Action => ({
  id: `srv.${safe(String(h.acct.renderKey))}.${safe(h.place)}.${c.name}`,
  title: c.name,
  command: { server: h.server, peer: h.peer },
  keywords: [c.description, h.server].filter(Boolean),
  scope: 'server',
  group: 'commands',
  icon: SquareTerminal,
  subtitle: () => c.description || `Command of ${h.server}`,
  available: ctx => ctx.acct === h.acct && h.here(),
  args: c.args.map(a => stepOf(a, h.at)),
  ...(c.args.length === 1
    ? {
        parse: (text: string) =>
          new RegExp(`^\\s*${c.name}\\s+(.+)$`, 'i').exec(text)?.[1]?.trim() ?? null,
      }
    : {}),
  run: async (ctx, args) => {
    const answer = await h.at.run(c.name, h.channel, sentArgs(c, args), ctx.signal)
    const jump = answer.jump
    return {
      kind: answer.ok ? 'ok' : 'error',
      text: answer.text || (answer.ok ? 'Done' : 'Not run'),
      spans: answer.spans,
      onlyYou: true,
      open: jump ? { label: 'Jump', run: () => h.at.open(jump) } : undefined,
    }
  },
})
