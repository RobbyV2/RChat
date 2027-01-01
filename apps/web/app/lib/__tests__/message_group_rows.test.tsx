import { describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { AccountProvider } from '../client/react'
import { testAccount } from './test_account'
import { createPeerFixture } from './peer_fixture'
import { formatStamp, fullTime } from '../timestamps'
import type { P2pMessage } from '../p2p/dm'
import type { Outgoing } from '../store_types'
import { OutboxRows, OutgoingRow, groupPadCls } from '../../components/message_pane'
import { messagePlaces } from '../message_groups'
import { GroupedRow } from '../../components/message_row'
import { Name } from '../../components/name'
import { personName } from '../names'
import { shownUser } from '../people'
import { PeerRow } from './helpers/peer_row'
import { MessageToolbar } from '../../components/message_toolbar'
import { msg, user } from './fixtures'
import { useDisplay } from '../display_store'
import { DISPLAY_DEFAULT } from '../display'

const AT = 1_800_000_000
const ms = AT * 1000

const checkTime = (html: string) => {
  const tag = html.match(/<time [^>]*>/)?.[0] ?? ''
  expect(tag).toContain(`dateTime="${new Date(ms).toISOString()}"`)
  expect(tag).toContain(`data-tooltip="${fullTime(ms)}"`)
  return tag.match(/class="([^"]*)"/)?.[1].split(' ') ?? []
}

// The text of the screen-reader-only author name that opens a grouped row, or null without one.
const srName = (html: string) => {
  const found = /data-grouped="true"[^>]*><span class="([^"]*)"[^>]*>(.*?)<\/span><div/.exec(html)
  if (!found || !found[1].split(' ').includes('sr-only')) return null
  return found[2].replace(/<[^>]*>/g, '')
}

describe('a grouped instance row', () => {
  const html = renderToStaticMarkup(
    <GroupedRow
      name={
        <Name
          of={personName(shownUser(user('alice', { display_name: 'Ally' }), null))}
          withUsername
          look="sr-only"
        />
      }
      ts={AT}
      size={36}
    >
      <p>second message</p>
    </GroupedRow>
  )

  test('names its author for screen readers only', () => {
    expect(srName(html)).toBe('Ally(alice)')
  })

  test('shows no avatar or visible name', () => {
    expect(html.includes('View profile')).toBe(false)
    expect(html.includes('<svg')).toBe(false)
    expect(html.slice(html.indexOf('</span><div')).includes('Ally')).toBe(false)
  })

  test('keeps hours and minutes in the gutter, the full date and time in its tooltip', () => {
    expect(html).toContain(`>${formatStamp(ms, 't', ms)}</time>`)
    const cls = checkTime(html)
    expect(cls).toContain('msg-first-line')
    expect(cls).toContain('opacity-0')
    expect(cls).toContain('group-hover:opacity-100')
    expect(html).toContain('second message')
  })

  test('shows the gutter time on focus only with a fine pointer, so a tap leaves none', () => {
    const cls = checkTime(html)
    expect(cls).toContain('pointer-fine:group-focus-within:opacity-100')
    expect(cls).not.toContain('group-focus-within:opacity-100')
  })
})

test('rows of one group have no gap between them', () => {
  expect(groupPadCls(true, true)).toBe(
    'px-(--space-md) pt-(--app-message-group-gap) pb-(--app-message-group-gap)'
  )
  expect(groupPadCls(true, false)).toBe(
    'px-(--space-md) pt-(--app-message-group-gap) pb-(--space-3xs)'
  )
  expect(groupPadCls(false, false)).toBe('px-(--space-md) pt-(--space-3xs) pb-(--space-3xs)')
  expect(groupPadCls(false, true)).toBe(
    'px-(--space-md) pt-(--space-3xs) pb-(--app-message-group-gap)'
  )
})

const barCls = (html: string) =>
  html.match(/<div role="toolbar"[^>]*class="([^"]*)"/)?.[1].split(' ')

test('the toolbar straddles the top edge of its row', () => {
  const cls = barCls(
    renderToStaticMarkup(<MessageToolbar m={msg(1)} react={false} actions={[]} onMore={() => {}} />)
  )
  expect(cls).toContain('-top-5')
})

const p: P2pMessage = {
  id: 'e1',
  sender: 'ik-bob',
  ts: ms,
  sentTs: ms,
  sortKey: 'e1',
  seq: 1,
  body: 'hello there',
  reply: null,
  mentions: [],
  fwd: null,
  att: [],
  edited: null,
  reactions: [],
  pinned: null,
  late: false,
  pending: false,
  failed: false,
  call: null,
}

const p2pRow = (
  first: boolean,
  last: boolean,
  over: Partial<P2pMessage> = {},
  mine = false,
  timedOut = false
) => {
  const owner = testAccount('bob')
  const app = createPeerFixture(owner, 'bob')
  const stored = { ...p, ...over }
  return renderToStaticMarkup(
    <AccountProvider session={owner}>
      <PeerRow
        app={app}
        p={stored}
        m={msg(1, {
          author: user('ik-bob', { display_name: 'Bobby' }),
          content: 'hello there',
          created_at: AT,
        })}
        first={first}
        last={last}
        me={mine ? stored.sender : null}
        timedOut={timedOut}
      />
    </AccountProvider>
  )
}

describe('a P2P row', () => {
  test('the first of its group shows the name and time', () => {
    const html = p2pRow(true, false)
    expect(checkTime(html)).not.toContain('opacity-0')
    expect(srName(html) === null).toBe(true)
    expect(html).toContain('Bobby</span>')
    expect(html).toContain('px-(--space-md) pt-(--app-message-group-gap) pb-(--space-3xs)')
  })

  test('a later one shows the time in the gutter and names the sender for screen readers', () => {
    const html = p2pRow(false, true)
    expect(srName(html)).toBe('Bobby')
    expect(html).toContain('data-grouped')
    expect(checkTime(html)).toContain('msg-first-line')
    expect(html).toContain(`>${formatStamp(ms, 't', ms)}</time>`)
    expect(html).toContain('px-(--space-md) pt-(--space-3xs) pb-(--app-message-group-gap)')
    expect(html).toContain('hello there')
  })

  test('compact, every row of a group shows its time and name on the text line', () => {
    useDisplay.setState({ display: { ...DISPLAY_DEFAULT, compact: true } })
    try {
      for (const first of [true, false]) {
        const html = p2pRow(first, !first)
        expect(html).toContain('data-compact')
        expect(html).not.toContain('data-grouped')
        expect(html).toContain('Bobby</span>')
        expect(checkTime(html)).toContain('msg-first-line')
        expect(html).toContain(`>${formatStamp(ms, 't', ms)}</time>`)
        expect(html).not.toContain('width="36"')
      }
      useDisplay.setState({ display: { ...DISPLAY_DEFAULT, compact: true, compactAvatars: true } })
      expect(p2pRow(true, false)).toContain('width="20"')
    } finally {
      useDisplay.setState({ display: DISPLAY_DEFAULT })
    }
  })

  test('the toolbar sits the same on a header row and a grouped one', () => {
    const header = barCls(p2pRow(true, false))
    expect(header).toContain('-top-5')
    expect(barCls(p2pRow(false, true))).toEqual(header)
  })

  test('a grouped own send not yet delivered shows its clock in the gutter', () => {
    const html = p2pRow(false, true, { pending: true }, true)
    expect(html).toContain('data-grouped')
    const gutter = html.slice(html.indexOf('data-grouped'), html.indexOf('hello there'))
    expect(gutter).toContain('data-pending')
    expect(gutter).toContain('aria-label="Not delivered yet"')
    expect(gutter).toContain('title="Waiting for them to come online"')
  })

  test('timed out, your own message keeps Delete and its download, and loses Reply, Edit and reactions', () => {
    const file = { h: 'h1', size: 10, blocks: 1, name: 'a.txt', mime: 'text/plain' }
    const own = (timedOut: boolean) => p2pRow(true, true, { att: [file] }, true, timedOut)
    const free = own(false)
    for (const label of ['Edit', 'Reply', 'Add reaction'])
      expect(free).toContain(`aria-label="${label}"`)
    const timed = own(true)
    expect(timed).toContain('aria-label="Delete message (hold Shift to skip confirmation)"')
    expect(timed).toContain('aria-label="Download a.txt"')
    for (const label of ['Edit', 'Reply', 'Add reaction'])
      expect(timed).not.toContain(`aria-label="${label}"`)
    const failed = p2pRow(true, true, { failed: true }, true, true)
    expect(failed).toContain('>Delete</button>')
    expect(failed).not.toContain('>Retry</button>')
  })

  test('a grouped own delivered send shows the time in the gutter', () => {
    const html = p2pRow(false, true, {}, true)
    const gutter = html.slice(html.indexOf('data-grouped'), html.indexOf('hello there'))
    expect(gutter).toContain(`>${formatStamp(ms, 't', ms)}</time>`)
    expect(gutter.includes('data-pending')).toBe(false)
  })
})

const outgoing = (status: Outgoing['status']): Outgoing => ({
  tempId: -1,
  key: 'c1',
  status,
  msg: msg(-1, {
    author: user('alice', { display_name: 'Ally' }),
    content: 'on its way',
    created_at: AT,
  }),
  pending: null,
  p2pExpiresIn: null,
  send: () => Promise.reject(new Error('unused')),
})

const outgoingRow = (status: Outgoing['status'], first: boolean, over: Partial<Outgoing> = {}) =>
  renderToStaticMarkup(
    <OutgoingRow
      o={{ ...outgoing(status), ...over }}
      author={user('alice', { display_name: 'Ally' })}
      server={null}
      place={{ first, last: true }}
      size={36}
      onJump={() => {}}
      onRetry={() => {}}
      onCancel={() => {}}
      onEdit={() => {}}
      onCopy={() => {}}
    />
  )

const withFile = (mode: 'server' | 'p2p' = 'server'): Partial<Outgoing> => ({
  pending: {
    file: new File(['x'.repeat(2048)], 'holiday.png', { type: 'image/png' }),
    spoiler: false,
    mode,
    scope: 'c1',
  },
})

describe('a send whose file is on its way up', () => {
  test('its card shows how far the upload is and stops it with Cancel upload', () => {
    const html = outgoingRow('sending', true, { ...withFile(), upload: { sent: 30, total: 100 } })
    expect(html).toContain('data-outgoing-file="sending"')
    expect(html).toContain('holiday')
    expect(html).toContain('Uploading 30%')
    expect(html).toContain('role="progressbar"')
    expect(html).toContain('aria-valuenow="30"')
    expect(html).toContain('aria-label="Cancel upload"')
    expect(html.includes('aria-label="Download')).toBe(false)
    // The card keeps its full strength; the text beside it waits dimmed.
    expect(html).toContain('<div class="opacity-50">')
    expect(html.match(/opacity-50/g)?.length).toBe(1)
  })

  test('waiting for its turn it can be cancelled before any byte moves', () => {
    const html = outgoingRow('queued', true, withFile())
    expect(html).toContain('aria-label="Cancel upload"')
    expect(html.includes('role="progressbar"')).toBe(false)
    expect(html).toContain('2 KB')
  })

  test('once the file is up the card offers nothing to stop', () => {
    const html = outgoingRow('sending', true, withFile())
    expect(html).toContain('data-outgoing-file="sending"')
    expect(html.includes('Cancel upload')).toBe(false)
    expect(html.includes('role="progressbar"')).toBe(false)
  })

  test('a failed one keeps its card with Retry and Delete', () => {
    const html = outgoingRow('failed', true, withFile())
    expect(html).toContain('data-outgoing-file="failed"')
    expect(html).toContain('>Retry</button>')
    expect(html).toContain('>Delete</button>')
    expect(html.includes('Cancel upload')).toBe(false)
    expect(html.includes('opacity-50')).toBe(false)
  })

  test('a file that stays on this device for its readers shows no upload', () => {
    const html = outgoingRow('sending', true, withFile('p2p'))
    expect(html).toContain('holiday')
    expect(html.includes('Uploading')).toBe(false)
    expect(html.includes('Cancel upload')).toBe(false)
  })
})

describe('a send on its way to the server', () => {
  test('the outbox takes the last group positions, with or without the delivered rows', () => {
    const session = testAccount('alice')
    const sending = outgoing('sending')
    const sends = [sending, { ...outgoing('failed'), tempId: -2 }]
    const places = messagePlaces([msg(1, { created_at: AT })], undefined, sends)
    const render = (group: typeof places) =>
      renderToStaticMarkup(
        <AccountProvider session={session}>
          <OutboxRows msgKey="c1" outgoing={sends} places={group} dayAbove={AT} />
        </AccountProvider>
      )
    const html = render(places)
    expect(html).toBe(render(places.slice(1)))
    expect(html).toContain('data-grouped')
    expect(html).toContain('Failed to send')
  })

  test('a send a server rule blocked keeps its text with Edit, Copy and Delete in place of Retry', () => {
    const html = outgoingRow('failed', true, { blocked: 'No links here.' })
    expect(html).toContain('>Blocked by a server rule</span>')
    expect(html).toContain('>No links here.</p>')
    expect(html).toContain('on its way')
    for (const label of ['Edit', 'Copy', 'Delete']) expect(html).toContain(`>${label}</button>`)
    expect(html).not.toContain('>Retry</button>')
    expect(html).not.toContain('Failed to send')
    const failed = outgoingRow('failed', true)
    expect(failed).toContain('Failed to send')
    expect(failed).toContain('>Retry</button>')
  })

  test('continuing its group, it is a dimmed grouped row that tells screen readers it is sending', () => {
    const html = outgoingRow('sending', false)
    expect(html).toContain('data-grouped')
    expect(html).toContain('opacity-50')
    expect(html).toContain('px-(--space-md) pt-(--space-3xs) pb-(--app-message-group-gap)')
    expect(srName(html)).toBe('Ally(alice)')
    expect(html).toContain('<span class="sr-only">Sending</span>')
    expect(html.includes('View profile')).toBe(false)
    expect(html).toContain('on its way')
  })

  test('starting a group, it shows the header with its status', () => {
    const html = outgoingRow('queued', true)
    expect(html.includes('data-grouped')).toBe(false)
    expect(html).toContain('View profile')
    expect(html).toContain('>Queued</span>')
    expect(html).toContain(
      'px-(--space-md) pt-(--app-message-group-gap) pb-(--app-message-group-gap)'
    )
  })

  test('a failed one shows its header with Retry and Delete, not dimmed', () => {
    const html = outgoingRow('failed', true)
    expect(html).toContain('Failed to send')
    expect(html).toContain('>Retry</button>')
    expect(html).toContain('>Delete</button>')
    expect(html.includes('opacity-50')).toBe(false)
  })
})
