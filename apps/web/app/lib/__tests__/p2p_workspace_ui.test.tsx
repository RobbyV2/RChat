import { expect, test } from 'bun:test'
import { renderToStaticMarkup as html } from 'react-dom/server'
import { PeerApps } from '../../components/apps/peer'
import type { Workspace, WorkspaceApp } from '../p2p/workspace'

const controls = {
  me: 'alice',
  busy: false,
  member: (key: string) => key,
  write: () => {
    throw new Error('Rendering must not write to a room.')
  },
}
const page: Workspace = {
  manage: true,
  full: false,
  channels: [{ id: 'general', name: 'Announcements' }],
  apps: [],
  unavailable: [],
}
const board: WorkspaceApp = {
  id: 'board',
  template: 'board',
  ch: 'general',
  writable: true,
  rows: [
    {
      id: 'a',
      author: 'alice',
      created: 20,
      updated: 30,
      head: 'x',
      revision: 'x',
      version: 1,
      values: { title: 'First', status: 'Doing' },
    },
    {
      id: 'b',
      author: 'bob',
      created: 20,
      updated: 30,
      head: 'y',
      revision: 'y',
      version: 1,
      values: { title: 'Second', status: 'Done', details: '<img src="unsafe">' },
    },
  ],
}

test('public app choices are only offered to managers with eligible channels', () => {
  const manager = html(<PeerApps {...controls} page={page} />)
  expect(manager).toContain('Install Board')
  expect(manager).toContain('Install Poll')
  expect(manager).toContain('Public channel')
  expect(manager).not.toMatch(/Office|Classroom|Forms/)
  expect(html(<PeerApps {...controls} page={{ ...page, manage: false }} />)).not.toContain(
    'Install Board'
  )
  const unavailable = html(<PeerApps {...controls} page={{ ...page, channels: [] }} />)
  expect(unavailable).not.toContain('Install Board')
  expect(unavailable).toContain('public text channel')
})

test('only a card author can edit it, and read-only views offer no mutation controls', () => {
  const markup = html(<PeerApps {...controls} page={{ ...page, apps: [board] }} />)
  expect(markup).toContain('First')
  expect(markup).toContain('Second')
  expect(markup).not.toContain('<img')
  expect(markup.match(/Edit card/g)).toHaveLength(1)
  expect(markup).toContain('Filter cards')
  const readOnly = html(
    <PeerApps
      {...controls}
      page={{ ...page, manage: false, apps: [{ ...board, writable: false }] }}
    />
  )
  expect(readOnly).not.toMatch(/Install |Remove app|Edit card|Remove card|Add card/)
  expect(readOnly).toContain('read-only')
})

test('poll totals are per proposal and only the current signer gets their own edit action', () => {
  const poll: WorkspaceApp = {
    ...board,
    template: 'poll',
    rows: board.rows.map((row, i) => ({
      ...row,
      values: { proposal: 'Movie night', vote: i ? 'No' : 'Yes' },
    })),
  }
  const markup = html(<PeerApps {...controls} page={{ ...page, manage: false, apps: [poll] }} />)
  expect(markup).toContain('Movie night')
  expect(markup).toContain('Yes · 1')
  expect(markup).toContain('No · 1')
  expect(markup).toContain('Abstain · 0')
  expect(markup.match(/Edit vote/g)).toHaveLength(1)
  expect(markup).not.toContain('>Vote<')
})
