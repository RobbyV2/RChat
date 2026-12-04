import { describe, expect, test } from 'bun:test'
import { commandAction, sentArgs, stepOf } from '../actions/server_commands'
import type { AccountSession } from '../client/session'
import type { CommandArgDef, CommandsAt, PlaceCommand } from '../place/commands'

const arg = (o: Partial<CommandArgDef> & Pick<CommandArgDef, 'name' | 'kind'>): CommandArgDef => ({
  required: false,
  min: null,
  max: null,
  options: [],
  ...o,
})

const at = (members: { value: string; label: string }[] | null): CommandsAt => ({
  side: members ? 'p2p' : 'hosted',
  list: async () => [],
  run: async () => ({ ok: true, text: '', jump: null }),
  members: () => members,
  channels: () => [{ value: '7', label: '#general' }],
  open: () => {},
})

// What the steps read of the palette's context: the viewer's name labels.
const ctx = { s: { streamer: false, profanityReady: false, me: null } } as never

const thanks: PlaceCommand = {
  name: 'thanks',
  description: 'Thank someone',
  args: [arg({ name: 'who', kind: 'member', required: true })],
  channels: null,
}

describe('server command steps', () => {
  test('each argument kind asks its own way', () => {
    const member = stepOf(arg({ name: 'who', kind: 'member', required: true }), at(null))
    expect(member.kind).toBe('text')
    if (member.kind === 'text') expect(member.check?.('', ctx)).toBe('Type a username')
    const picked = stepOf(
      arg({ name: 'who', kind: 'member' }),
      at([{ value: 'ik1', label: 'Bob' }])
    )
    expect(picked.kind === 'choice' && picked.choices(ctx, '').map(c => c.value)).toEqual(['ik1'])
    const n = stepOf(arg({ name: 'n', kind: 'number', min: 1, max: 9 }), at(null))
    if (n.kind !== 'text') throw new Error('a number is typed')
    expect([n.check?.('', ctx), n.check?.('x', ctx), n.check?.('10', ctx)]).toEqual([
      null,
      'Type a whole number',
      'From 1 to 9',
    ])
    const text = stepOf(arg({ name: 'note', kind: 'text', max: 3 }), at(null))
    if (text.kind !== 'text') throw new Error('text is typed')
    expect(text.check?.('long', ctx)).toBe('At most 3 characters')
    const team = stepOf(arg({ name: 'team', kind: 'choice', options: ['Red', 'Blue'] }), at(null))
    expect(team.kind === 'choice' && team.choices(ctx, '').map(c => c.value)).toEqual([
      'Red',
      'Blue',
    ])
    const where = stepOf(arg({ name: 'where', kind: 'channel' }), at(null))
    expect(where.kind === 'choice' && where.choices(ctx, '').map(c => c.value)).toEqual(['7'])
  })

  test('a run sends filled arguments, members without their @', () => {
    expect(sentArgs(thanks, { who: ' @Bob ' })).toEqual({ who: 'Bob' })
    expect(sentArgs(thanks, { who: '' })).toEqual({})
  })

  test('a one-argument command reads its argument inline', () => {
    const acct = { renderKey: 3 } as unknown as AccountSession
    const action = commandAction(thanks, {
      acct,
      at: at(null),
      place: 'hostedServer:club',
      server: 'Club',
      channel: '7',
      here: () => true,
      told: () => {},
    })
    expect(action.id).toBe('srv.3.hostedServer-club.thanks')
    expect(action.parse?.('thanks @bob')).toBe('@bob')
    expect(action.parse?.('thank bob')).toBeNull()
  })
})
