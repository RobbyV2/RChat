import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

// Server commands on a P2P server: a member runs a command of the room's docs in a channel, hears
// what its `notify` says at once, and the runners carry out the rest of the doc on the `cmd`.

const plain = (text: string) => text.replaceAll('⁠', '')

describe('commands on the net', () => {
  afterEach(() => stopAll())

  test('a member runs a command, hears back alone, and its post and role follow', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: null, bits: 0 })
    const ch = general(a, room)
    const automations = p2pAutomations(a.servers, room)
    for (const doc of [
      {
        name: 'Thanks',
        trigger: {
          type: 'command',
          name: 'thanks',
          description: 'Thank someone',
          channels: { only: [{ channel: ch }] },
          args: [{ name: 'who', type: 'member', required: true }],
        },
        actions: [
          { aid: 'n', type: 'notify', text: 'Thanks sent to {args.who}' },
          { aid: 'p', type: 'send_message', channel: 'here', text: 'Thanks {args.who}!' },
        ],
      },
      {
        name: 'Team',
        trigger: {
          type: 'command',
          name: 'team',
          args: [
            {
              name: 'team',
              type: 'choice',
              required: true,
              options: [{ label: 'Fans', role: fans }],
            },
          ],
        },
        actions: [{ aid: 'r', type: 'add_role', role: { arg: 'team' } }],
      },
    ]) {
      const saved = await automations.create(doc)
      if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    }
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 2,
      'Cora has the docs',
      1_000
    )
    expect(
      (await c.servers.commandRuns.roomCommands(room)).map(x => [x.name, x.args.map(d => d.kind)])
    ).toEqual([
      ['team', ['choice']],
      ['thanks', ['member']],
    ])

    const commands = await c.servers.commandRuns.roomCommands(room)
    expect(commands.find(c => c.name === 'thanks')?.channels).toEqual([ch])
    expect(commands.find(c => c.name === 'team')?.channels).toBeNull()
    const answer = await c.servers.runCommand(room, ch, 'thanks', { who: b.node.ik })
    expect('refused' in answer).toBe(false)
    expect(plain(answer.text)).toBe('Thanks sent to Bob')
    if (!('refused' in answer)) {
      const [span] = answer.spans
      expect(span.arg).toBe('args.who')
      expect(plain(answer.text.slice(span.start, span.end))).toBe('Bob')
    }
    const posts = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages
        .filter(x => !x.system)
        .map(x => plain(x.body))
    await pump(
      clock,
      async () => (await posts(c)).includes('Thanks Bob!'),
      'a runner posts for the command',
      1_000
    )

    for (const [args, arg] of [
      [{}, 'who'],
      [{ who: 'nobody' }, 'who'],
      [{ who: b.node.ik, extra: '1' }, 'extra'],
    ] as const) {
      const refused = await c.servers.runCommand(room, ch, 'thanks', args)
      expect('refused' in refused && refused.arg).toBe(arg)
    }
    const missing = await c.servers.runCommand(room, ch, 'nope', {}).then(
      () => '',
      (e: unknown) => String(e)
    )
    expect(missing).toContain('No such command')

    await clock.advance(30_000)
    await c.servers.runCommand(room, ch, 'team', { team: 'Fans' })
    await pump(
      clock,
      async () => a.servers.sumOf(room).members[c.node.ik]?.roles.includes(fans) === true,
      'the choice gives its role',
      1_000
    )
  }, 180_000)
})
