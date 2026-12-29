import 'fake-indexeddb/auto'
import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  downloadBlock,
  downloadBytes,
  downloadSummary,
  fileBytes,
  groupPlan,
  queueDownloads,
} from '../../components/offline_copy'
import { DownloadRow } from '../../components/offline_downloads'
import { DownloadPicker } from '../../components/offline_picker'
import { readPage } from '../../components/offline_reader'
import { RetentionControls } from '../../components/offline_storage'
import { AccountProvider } from '../client/react'
import { newDownload, type Destination, type Download } from '../offline/download'
import { MIB } from '../offline/retention'
import { viewedHistory } from '../offline/viewed'
import { eraseDownloads, openDownloads } from '../platform/web_downloads'
import { ChannelPermBit, type InstanceInfo } from '../types'
import { dmWith, me, msg, serverDetail, summary, textChannel, user } from './fixtures'
import { testAccount } from './test_account'
import { own } from './helpers/fixture'

const target = { scope: 'c:1', server: 'club', label: 'general', sensitive: false } as const
const partial = () => newDownload(target, 1, 4 * MIB, null)
const finished = () => {
  const first = partial()
  return {
    ...first,
    saved: { ...first.pending!, synced: 5, held: 3, files: MIB, bytes: MIB },
    pending: null,
  }
}

function fixture() {
  const account = testAccount('alex')
  account.store.setState(s => ({
    guest: false,
    home: false,
    instance: { id: 'host', features: { bulk: true }, e2ee: false } as InstanceInfo,
    settings: { ...s.settings, room_events: true, bulk: true },
    me: me('alex', { servers: [summary('club')] }),
    dms: [dmWith(7, user('sam'))],
    servers: {
      club: serverDetail('club', {
        channels: [
          {
            ...textChannel(1),
            name: 'general',
            my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
          },
          { ...textChannel(2), kind: 'voice', my_perms: ChannelPermBit.ViewChannels },
        ],
      }),
    },
    view: { kind: 'channel', server: 'club', channelId: 1 },
  }))
  const history = own(viewedHistory(account)!, value => value.erase())
  function picker(...rows: Download[]) {
    Object.assign(account.store.getInitialState(), account.store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <DownloadPicker downloads={history.downloads} rows={rows} busy={false} start={() => {}} />
      </AccountProvider>
    )
  }
  function row(copy: Download, canStart = true) {
    Object.assign(account.store.getInitialState(), account.store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <DownloadRow
          history={history}
          row={copy}
          canStart={canStart}
          busy={false}
          run={async () => {}}
          start={() => {}}
        />
      </AccountProvider>
    )
  }
  return { account, history, picker, row }
}

test('the picker names one conversation, shows a per-file limit, and never defaults to a group', () => {
  const { picker, account } = fixture()
  const html = picker()
  expect(html).toContain('club · #general')
  expect(html).toContain('Download this conversation')
  expect(html).toContain('Maximum size per file')
  expect(html).toContain('Text only')
  expect(html).toContain('4 MB')
  expect(html).toContain('metered connections')
  expect(html).not.toContain('Download from server')
  expect(html).not.toContain('Download direct messages')
  expect(picker(finished())).toContain('Refresh this conversation')
  const old = finished()
  expect(picker({ ...old, saved: { ...old.saved, fileLimit: 0, files: 0 } })).toContain(
    'Saves messages without files.'
  )
  expect(picker(partial())).not.toContain('Maximum size per file')
  expect(picker({ ...finished(), denied: true })).not.toContain('Refresh this conversation')
  account.store.setState({ home: true })
  expect(picker()).not.toContain('Download this conversation')
  account.store.setState({ home: false, view: { kind: 'dm', dmId: 7 } })
  expect(picker()).toContain('@sam')
  account.store.setState({ dms: [dmWith(7, user('sam'), { closed: true })] })
  expect(picker()).not.toContain('Download this conversation')
})

test('retention fields share one column until their pane can fit two full-width selects', () => {
  const { history } = fixture()
  const html = renderToStaticMarkup(<RetentionControls history={history} disabled />)
  expect(html).toContain('@container')
  expect(html).toContain('grid-cols-1')
  expect(html).toContain('@md:grid-cols-2')
  expect(html.match(/<select[^>]*disabled[^>]*w-full/g)).toHaveLength(4)
})

test('a voice room downloads only its schedule, and a staff view cannot select it', () => {
  const { account, picker } = fixture()
  account.store.setState({ view: { kind: 'channel', server: 'club', channelId: 2 } })
  const html = picker()
  expect(html).toContain('Download room schedule')
  expect(html).not.toContain('Maximum size per file')
  account.store.setState({ staffOpen: [2] })
  expect(picker()).not.toContain('Download room schedule')
})

test('group download previews exclude denied, saved and running scopes and count resumable copies', () => {
  const targets: Destination[] = Array.from({ length: 5 }, (_, i) => ({
    ...target,
    scope: `c:${i + 1}` as const,
  }))
  const rows: Download[] = [
    finished(),
    { ...partial(), scope: 'c:2', denied: true },
    { ...partial(), scope: 'c:3' },
    { ...partial(), scope: 'c:4' },
  ]
  const result = groupPlan(targets, rows, scope => (scope === 'c:4' ? 'Queued' : null))
  expect(result).toEqual({ queue: [targets[2], targets[4]], resume: 1, unchanged: 3 })
})

test('stored size includes files and both copies during refresh, without claiming the new one is saved', () => {
  const previous = finished()
  const next = newDownload(target, 8, MIB, previous.saved)
  Object.assign(next.pending!, { held: 10, bytes: 2 * MIB, files: 3 * MIB, omitted: 1, missing: 2 })
  const line = downloadSummary(next, 'Downloading')
  expect(downloadBytes(next)).toBe(7 * MIB)
  expect(fileBytes(next)).toBe(4 * MIB)
  expect(line).toContain('Downloading · 10 messages · 5.0 MB')
  expect(line).toContain('1 message skipped')
  expect(line).toContain('2 files skipped')
  expect(line).toContain('Available offline · 3 messages · 2.0 MB')
  expect(line).not.toContain('up to date')
  expect(downloadSummary({ ...next, denied: true }, null)).not.toContain('Available offline')
  expect(downloadSummary({ ...previous, saved: { ...previous.saved, held: 0 } }, null)).toContain(
    'No messages saved'
  )
})

test('a refresh keeps the in-progress and saved sizes on separate lines beside Pause', () => {
  const { row, history } = fixture()
  const next = newDownload({ ...target, label: 'general'.repeat(12) }, 8, MIB, finished().saved)
  Object.assign(next.pending!, { held: 10, bytes: 2 * MIB, files: 3 * MIB })
  history.downloads.state = () => 'Downloading'
  const html = row(next)
  expect(html).toContain('whitespace-pre-line')
  expect(html).toContain(
    'Update · Downloading · 10 messages · 5.0 MB · 3.0 MB in files\nAvailable offline · 3 messages · 2.0 MB'
  )
  expect(html).toContain('aria-label="Pause club · #' + 'general'.repeat(12) + '"')
  expect(html).toContain('flex-wrap')
  expect(html).not.toContain('truncate')
})

test('pause remains available when a policy changes, while resuming or retrying requires access', () => {
  const { row, history } = fixture()
  const copy = partial()
  expect(row(copy)).toContain('Resume')
  expect(row(copy, false)).not.toContain('Resume')
  expect(row({ ...copy, denied: true })).not.toContain('Resume')
  history.downloads.state = () => 'Queued'
  expect(row(copy, false)).toContain('Pause club · #general')
  history.downloads.state = () => 'Interrupted. Resume to try again.'
  expect(row(copy)).toContain('Retry')
  expect(row(copy, false)).not.toContain('Retry')
  expect(row(finished())).not.toContain('Remove download')
})

test('the local reader pages across compressed batches and rejects stale or revoked copies', async () => {
  const owner = {
    username: 'test',
    shared: false as const,
    instance: 'reader',
    device: 'one',
    origin: 'https://reader.test',
    signal: new AbortController().signal,
  }
  const store = await openDownloads(owner)
  try {
    const empty = await store.start(target, 1, 0, null)
    const batch = (start: number) =>
      Array.from({ length: 36 }, (_, i) =>
        msg(start + i, { content: start + i === 1 ? 'first' : 'next' })
      )
    const pending = await store.append(empty, batch(37), 37, 2)
    const saved = await store.append(pending, batch(1), null, 3)
    const latest = await readPage(store, saved, '', undefined, owner.signal)
    expect(latest.rows.map(m => m.id)).toEqual(Array.from({ length: 50 }, (_, i) => i + 23))
    expect(latest.earlier).toBe(true)
    const earlier = await readPage(store, saved, '', latest.rows[0].id, owner.signal)
    expect(earlier.rows).toHaveLength(22)
    expect(earlier.earlier).toBe(false)
    expect(
      (await readPage(store, saved, 'first', undefined, owner.signal)).rows.map(m => m.id)
    ).toEqual([1])
    const denied = await store.deny(saved)
    await expect(readPage(store, saved, '', undefined, owner.signal)).rejects.toThrow()
    await expect(readPage(store, denied!, '', undefined, owner.signal)).rejects.toThrow()
  } finally {
    store.close()
    await eraseDownloads(owner)
  }
})

test('pausing while a batch is being queued covers the in-flight entry and stops later entries', async () => {
  const { account } = fixture()
  const batch = new AbortController()
  const jobs: string[] = []
  const downloads = {
    available: () => true,
    enqueue: async (targets: Destination[], limit: number, resume = false) => {
      jobs.push('start ' + targets[0].scope)
      expect(limit).toBe(MIB)
      expect(resume).toBe(true)
      batch.abort()
    },
    pause: (scope: string) => {
      jobs.push('pause ' + scope)
    },
  }
  await queueDownloads(
    downloads,
    account.store.getState,
    [target, { ...target, scope: 'c:2' }],
    MIB,
    batch.signal
  )
  expect(jobs).toEqual(['start c:1', 'pause c:1'])
})

test('a policy change mid-batch prevents the next download, and stays with its login', async () => {
  const { account } = fixture()
  const { store } = account
  const signal = account.lifetime.sessionMark()
  const jobs: string[] = []
  const downloads = {
    available: () => true,
    enqueue: async (targets: Destination[]) => {
      jobs.push(targets[0].scope)
      const none = { count: 0, items: [], more: false }
      store.setState({
        accountRules: {
          username: 'alex',
          session: signal,
          value: {
            label: 'Limited',
            message: '',
            restricted: ['bulk'],
            values: { bulk: false },
            unenforceable: [],
            listed: none,
            auto_join: none,
            rev: 1,
          },
        },
      })
    },
    pause: () => {},
  }
  expect(downloadBlock(store.getState())).toBeNull()
  await expect(
    queueDownloads(downloads, store.getState, [target, { ...target, scope: 'c:2' }], 0, signal)
  ).rejects.toThrow()
  expect(jobs).toEqual(['c:1'])
  expect(downloadBlock(store.getState())).toContain('off for your account')
  expect(downloadBlock({ ...store.getState(), me: me('jo') })).toBeNull()
  expect(downloadBlock({ ...store.getState(), policyPending: true })).toContain('Checking')
})
