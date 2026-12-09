import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PrivateMark, SlowMark } from '../../components/channel_marks'
import { slowTitle } from '../slowmode'

test('the private and slow marks say what they mean', () => {
  const lock = renderToStaticMarkup(<PrivateMark />)
  expect(lock).toContain('aria-label="Private channel"')
  expect(lock).toContain('role="img"')
  const slow = renderToStaticMarkup(<SlowMark seconds={30} />)
  expect(slow).toContain(`aria-label="${slowTitle(30)}"`)
  expect(slow.includes('data-p2p-slow')).toBe(false)
  expect(renderToStaticMarkup(<SlowMark seconds={30} peer />)).toContain('data-p2p-slow')
})
