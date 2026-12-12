import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RingBanner } from '../../components/voice_grid'
import { p2pName, personName } from '../names'
import { shownUser } from '../people'
import { user } from './fixtures'

const draw = (incoming: boolean, p2p: boolean) =>
  renderToStaticMarkup(
    <RingBanner
      p2p={p2p}
      incoming={incoming}
      user={user('bob')}
      streamer={false}
      caller={p2p ? p2pName('Bob') : personName(shownUser(user('bob'), null))}
      type={ringing => <i>{ringing ? 'Incoming call' : 'Voice call'}</i>}
      link={{ title: 'Go to DM', lead: 'DM with', name: <b>Bob</b> }}
      onGo={() => {}}
      onCancel={() => {}}
      onAccept={() => {}}
      onDecline={() => {}}
    />
  )

test('a call you place shows as a pill to go to it or cancel it, on both sides', () => {
  for (const p2p of [false, true]) {
    const html = draw(false, p2p)
    expect(html).toContain('role="status"')
    expect(html).toContain('Calling')
    expect(html).toContain('aria-label="Cancel call"')
    expect(html).toContain('Voice call')
  }
})

test('a call you receive shows the card with who calls and the way to the conversation', () => {
  for (const p2p of [false, true]) {
    const html = draw(true, p2p)
    expect(html).toContain('Incoming call')
    expect(html).toContain('DM with')
    expect(html.includes('Cancel call')).toBe(false)
  }
})
