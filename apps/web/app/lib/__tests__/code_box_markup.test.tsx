import { afterEach, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { CodeBox } from '../../components/code_box'
import { useStore } from '../store'

const initial = useStore.getInitialState()
const saved = { ...initial }
afterEach(() => void Object.assign(initial, saved))

test('a contact code and an invite code draw in one box with their own labels', () => {
  Object.assign(initial, { streamer: false })
  const contact = renderToStaticMarkup(
    <CodeBox text="CARD" what="contact">
      note
    </CodeBox>
  )
  expect(contact).toContain('data-p2p-card')
  expect(contact).toContain('aria-label="Your P2P contact code"')
  expect(contact).toContain('aria-label="Copy contact code"')
  expect(contact).toContain('note')
  const invite = renderToStaticMarkup(
    <CodeBox text="CODE" what="invite">
      note
    </CodeBox>
  )
  expect(invite).toContain('data-p2p-code')
  expect(invite).toContain('aria-label="Invite code"')
})

test('streamer mode keeps either code hidden until asked for', () => {
  Object.assign(initial, { streamer: true })
  const html = renderToStaticMarkup(
    <CodeBox text="SECRET" what="contact">
      note
    </CodeBox>
  )
  expect(html).toContain('Show code')
  expect(html.includes('SECRET')).toBe(false)
})
