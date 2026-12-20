import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AutomationBuilder } from '../../components/automations/builder'
import { GiveawayCard } from '../../components/automations/giveaway_card'
import type { Giveaway } from '../giveaway'
import type { AutomationRow, AutomationSource } from '../automation_source'
import { p2pName, personCalled } from '../names'
import type { AutomationsAt } from '../place/automations'
import { constant } from '../place/live'

const noop = () => {}

const never = (): Promise<never> => new Promise(() => {})

const source: AutomationSource = {
  list: never,
  create: never,
  update: never,
  setEnabled: never,
  remove: never,
  takeover: never,
  paused: never,
  setPaused: never,
  runs: never,
  tryIt: never,
  setRoleMemory: never,
  postPanel: never,
}

const at = (o: Partial<AutomationsAt> = {}): AutomationsAt => ({
  side: 'hosted',
  source,
  manages: constant(true),
  locks: constant(false),
  remembers: constant(false),
  changed: constant(0),
  me: () => personCalled('Alice', 'alice', true),
  ownerName: owner => personCalled(owner, owner),
  roles: () => [{ id: '7', name: 'Muted' }],
  channels: () => [
    { id: '1', name: 'general', kind: 'text' },
    { id: '2', name: 'lounge', kind: 'voice' },
  ],
  categories: () => [],
  wireId: Number,
  validate: () => [],
  myKey: () => 'alice',
  memberKey: name => name,
  ...o,
})

const body = {
  name: 'Word filter',
  enabled: true,
  tz: 'UTC',
  trigger: { type: 'message_sent', channels: { except: [{ channel: 1 }] }, guard: true },
  conditions: [{ type: 'not', of: { type: 'is_staff' } }],
  actions: [
    { aid: 'a1', type: 'block', message: 'Watch your language' },
    { aid: 'a2', type: 'timeout', seconds: 600 },
    { aid: 'a3', type: 'post_panel', channel: 1, text: 'Pick' },
  ],
}

const row = (o: Partial<AutomationRow> = {}): AutomationRow => ({
  id: '5',
  name: 'Word filter',
  enabled: true,
  kit: null,
  body,
  status: 'ok',
  statusDetail: null,
  owner: 'bob',
  runs: 3,
  lastRunAt: 9,
  locked: false,
  ...o,
})

const draw = (place: AutomationsAt, r: AutomationRow | null = row()) =>
  renderToStaticMarkup(
    <AutomationBuilder
      at={place}
      row={r}
      start={r?.body ?? body}
      step={null}
      onSaved={noop}
      onBack={noop}
    />
  )

describe('the automation builder', () => {
  test('lays out when, only if and do, with what each part holds', () => {
    const html = draw(at())
    for (const part of ['aria-label="When"', 'aria-label="Only if"', 'aria-label="Do"'])
      expect(html).toContain(part)
    expect(html).toContain('value="Word filter"')
    expect(html).toContain('<option value="except" selected="">All but some channels</option>')
    expect(html).toContain('Check it before it posts, so it can be blocked')
    expect(html).toContain('>Not</p>')
    expect(html).toContain('aria-label="Condition"')
    expect(html).toContain('1. Block the message')
    expect(html).toContain('2. Time out')
    expect(html).toContain('<option value="minutes" selected="">minutes</option>')
    expect(html).toContain('Run after the message posts')
    expect(html).toContain('3. Post role panel')
    expect(html).not.toContain('Time zone')
  })

  test('every icon-only control says what it does', () => {
    const html = draw(at())
    for (const label of ['Back to automations', 'Move up', 'Move down', 'Remove action'])
      expect(html).toContain(`aria-label="${label}"`)
    expect(html).toContain('data-tooltip="Move down"')
    const firstUp = /<button[^>]*aria-label="Move up"[^>]*>/.exec(html)?.[0] ?? ''
    expect(firstUp).toContain('disabled')
  })

  test('says who it runs as, through the name component', () => {
    const html = draw(at())
    expect(/Runs as <[^>]*class="[^"]*streamer[^"]*"[^>]*>bob</.test(html)).toBe(true)
    const fresh = draw(at(), null)
    expect(fresh).toContain('New automation')
    expect(/Runs as <[^>]*streamer[^>]*>Alice</.test(fresh)).toBe(true)
    expect(fresh).not.toContain('Show runs')
    expect(html).toContain('Show runs')
  })

  test('a locked automation reads only for someone who may not lock', () => {
    const locked = row({ locked: true, body: { ...body, options: { locked: true } } })
    const html = draw(at(), locked)
    expect(html).toContain('Only the server creator can change this.')
    expect(/<button[^>]*>Save/.exec(html)?.[0]).toContain('disabled')
    const creator = draw(at({ locks: constant(true) }), locked)
    expect(creator).not.toContain('Only the server creator can change this.')
    expect(creator).toContain('aria-label="Only the server creator can change this"')
  })

  test('someone who does not manage automations only reads', () => {
    const html = draw(at({ manages: constant(false) }))
    expect(html).toContain('Only members who manage automations change these.')
    expect(html).not.toContain('Delete')
  })

  test('a P2P server says its members can read automations', () => {
    const html = draw(
      at({
        side: 'p2p',
        wireId: id => id,
        me: () => p2pName('Alice', true),
        ownerName: () => p2pName('Bob'),
      })
    )
    expect(html).toContain('Members of this server can read its automations.')
    expect(draw(at())).not.toContain('Members of this server can read')
  })

  test('a kit shows its own card', () => {
    const sticky = {
      ...body,
      trigger: { type: 'message_sent', channels: { only: [{ channel: 1 }] } },
      actions: [{ aid: 's', type: 'sticky' }],
      kit: { kit: 'sticky', channel: 1, text: 'Read the rules', every: 5, min_seconds: 30 },
    }
    const html = draw(at(), row({ body: sticky }))
    expect(html).toContain('aria-label="Sticky message"')
    expect(html).toContain('After this many messages')
    expect(html).toContain('>Read the rules</textarea>')
    const desk = {
      ...body,
      trigger: { type: 'component', panel: 'tickets' },
      actions: [{ aid: 't', type: 'open_ticket' }],
      kit: {
        kit: 'tickets',
        category: 0,
        staff_roles: [],
        name: 'ticket-{count}',
        max_open_per_member: 3,
        intro: 'We will help',
        close_after_days: 30,
      },
    }
    const tickets = draw(
      at({ categories: () => [{ id: '4', name: 'Support' }] }),
      row({ body: desk })
    )
    expect(tickets).toContain('aria-label="Tickets"')
    expect(tickets).toContain('<option value="" selected="">Pick a category</option>')
    expect(tickets).toContain('>Support</option>')
    expect(tickets).toContain('>We will help</textarea>')
  })

  test('a schedule asks for its time zone', () => {
    const html = draw(
      at(),
      row({
        body: {
          ...body,
          trigger: { type: 'schedule', schedule: { kind: 'weekly', days: ['mon'], at: '09:30' } },
        },
      })
    )
    expect(html).toContain('aria-label="Time zone"')
    expect(html).toContain('value="09:30"')
    expect(html).toContain('<option value="weekly" selected="">On days of the week</option>')
  })
})

test('a role panel edits its channel, text, limits, labels, emoji, order and permission grants', () => {
  const panel = {
    ...body,
    trigger: { type: 'component', panel: 'roles' },
    conditions: [],
    actions: [{ aid: 'a1', type: 'post_panel', channel: 1, text: 'Choose a team' }],
    kit: {
      kit: 'role_panel',
      style: 'menu',
      mode: { kind: 'limit', n: 2 },
      roles: [{ role: 7, label: 'Helpers', emoji: '🌷' }],
    },
  }
  const html = draw(
    at({ roles: () => [{ id: '7', name: 'Helper', privileged: true }] }),
    row({ body: panel })
  )
  for (const part of [
    'Panel channel',
    'Panel text',
    'Choose a team',
    'Pick once',
    'Up to a limit',
    'Maximum roles',
    '🌷',
    'Helpers',
    'May give permissions',
    'Move role up',
    'Move role down',
    'Remove role',
    'Add role',
    'beyond Mention everyone',
  ])
    expect(html).toContain(part)
  expect(html.match(/type="radio"/g)).toHaveLength(9)
  expect(html).not.toContain('&quot;role&quot;')
  const see = draw(at({ manages: constant(false) }), row({ body: panel }))
  expect(see).not.toContain('>Post panel<')
  expect(see.match(/<input[^>]*type="radio"[^>]*>/g)?.every(r => r.includes('disabled'))).toBe(true)
})

describe('giveaways', () => {
  const card = (
    place: AutomationsAt,
    result: Partial<Giveaway> = {},
    disabled: string | null = null
  ) =>
    renderToStaticMarkup(
      <GiveawayCard
        at={place}
        draw={{
          ends_at: 2000000000,
          entered: false,
          closed: false,
          count: 2,
          round: 0,
          winners: [],
          ...result,
        }}
        busy={false}
        press={noop}
        refresh={noop}
        disabled={disabled}
      />
    )

  test('edits the prize, channel, number of winners, local deadline and requirements', () => {
    const giveaway = {
      ...body,
      trigger: { type: 'component', panel: 'giveaway' },
      conditions: [],
      actions: [{ aid: 'a1', type: 'post_giveaway' }],
      kit: {
        kit: 'giveaway',
        prize: 'A scarf',
        channel: 1,
        winners: 1,
        ends_at: 2000000000,
        requirements: [],
      },
    }
    const html = draw(at(), row({ body: giveaway, kit: 'giveaway' }))
    for (const label of [
      'A scarf',
      'Post in',
      'Number of winners',
      'Enter until',
      'type="datetime-local"',
      'Entry requirements (optional)',
      'Post giveaway',
    ])
      expect(html).toContain(label)
  })

  test('offers one entry action and reserves ending the draw for managers', () => {
    const member = at({ manages: constant(false) })
    expect(card(member)).toContain('>Enter<')
    expect(card(member)).not.toContain('End now')
    expect(card(member, { entered: true })).toContain('>Leave<')
    expect(card(member, { entered: true })).not.toContain('>Enter<')
    expect(card(at())).toContain('>End now<')
    expect(card(at(), {}, 'Sign in to use this')).not.toContain('<button')
    expect(card(at(), { closed: true })).toContain('Drawing winners')
    expect(card(at(), { closed: true })).not.toContain('<button')
  })

  test('renders filtered winner names and the seed, reserving rerolls for managers', () => {
    const result = { closed: true, round: 1, seed: 'a'.repeat(64), winners: ['bob'] }
    const html = card(at({ side: 'p2p', manages: constant(false) }), result)
    expect(html).toContain('From entries this device has received.')
    expect(html).toContain(result.seed)
    expect(html).toMatch(/streamer[^>]*>bob</)
    expect(html).not.toContain('<button')
    expect(card(at(), result)).toContain('>Reroll<')
    expect(card(at(), { ...result, winners: [] })).toContain('No eligible entrants left.')
  })
})
