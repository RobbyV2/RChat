import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelHeading } from '../../components/channel_topic'
import { Name } from '../../components/name'
import { roomName } from '../names'

test("without a channel the heading shows the server's name through the name component", () => {
  const html = renderToStaticMarkup(
    <ChannelHeading own={false} fallback={<Name of={roomName('Harbor')} />} />
  )
  expect(html).toContain('Harbor')
  expect(html).toContain('streamer')
})
