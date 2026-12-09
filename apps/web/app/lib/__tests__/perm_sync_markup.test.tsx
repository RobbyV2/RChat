import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { SyncLine, SyncedNote } from '../../components/perm_sync'

test('a channel says whether it copies its category, with Sync now only when it does not', () => {
  const synced = renderToStaticMarkup(<SyncLine category="Team" synced onSync={() => {}} />)
  expect(synced).toContain('Synced with Team. Changing a rule here stops it.')
  expect(synced.includes('Sync now')).toBe(false)
  expect(synced).toContain('data-sync')
  const apart = renderToStaticMarkup(
    <SyncLine peer category="Team" synced={false} onSync={() => {}} />
  )
  expect(apart).toContain('Not synced with Team.')
  expect(apart).toContain('Sync now')
  expect(apart).toContain('data-p2p-sync')
})

test('a category says how many channels its rules reach', () => {
  expect(renderToStaticMarkup(<SyncedNote count={1} />)).toContain('Applies to 1 synced channel.')
  expect(renderToStaticMarkup(<SyncedNote count={3} />)).toContain(
    'Applies to 3 synced channels.'
  )
})
