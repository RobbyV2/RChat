import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelHeading } from '../../components/channel_topic'
import { Name } from '../../components/name'
import { roomName } from '../names'

test('the phone header separates the title and topic inside one centered touch target', () => {
  const html = renderToStaticMarkup(
    <ChannelHeading
      own
      channel={{ id: 'room', kind: 'text', name: 'general', topic: 'About us' }}
    />
  )
  expect(html.match(/<button\b/g)).toHaveLength(1)
  expect(html).toMatch(
    /<button[^>]*data-channel-summary[^>]*>.*data-channel-title.*data-topic-text.*<\/button>/
  )
  const css = readFileSync(new URL('../../globals.css', import.meta.url), 'utf8')
  const stacked = css.match(
    /@media \(width < 64rem\)\s*\{\s*\[data-channel-summary\]\s*\{([^}]+)\}/
  )?.[1]
  expect(stacked).toContain('justify-content: center')
  expect(stacked).toContain('min-block-size: var(--app-touch-size)')
  expect(stacked).toContain('gap: var(--space-2xs)')
})

test("without a channel the heading shows the server's name through the name component", () => {
  const html = renderToStaticMarkup(
    <ChannelHeading own={false} fallback={<Name of={roomName('Harbor')} />} />
  )
  expect(html).toContain('Harbor')
  expect(html).toContain('streamer')
})
