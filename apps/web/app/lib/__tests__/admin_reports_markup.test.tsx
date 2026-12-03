import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Reported } from '../../components/admin/reports'
import type { SnapMessage } from '../api/gen'

const message = (franked: SnapMessage['franked']): SnapMessage => ({
  id: 5,
  author: { username: 'bob', display_name: 'Bobby' },
  webhook: null,
  kind: 'user',
  content: 'the walrus meets at noon',
  created_at: 1_700_000_000,
  edited_at: null,
  file: null,
  franked,
  thread_root_id: null,
})

const checked = { annotation_id: null, author_mismatch: false, ping_mismatch: false }

test('a reported encrypted message shows whether its reveal checked out', () => {
  const verified = renderToStaticMarkup(<Reported m={message({ ...checked, verified: true })} />)
  expect(verified).toContain('data-proof="Verified"')
  expect(verified).toContain('the walrus meets at noon')
  expect(verified).toContain('streamer')
  const tampered = renderToStaticMarkup(<Reported m={message({ ...checked, verified: false })} />)
  expect(tampered).toContain('data-proof="Not verified"')
  expect(tampered).toContain('match what the author')
  const plain = renderToStaticMarkup(<Reported m={message(null)} />)
  expect(plain).toContain('data-proof=""')
  expect(plain).not.toContain('Verified')
})
