import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PeerStageBar } from '../../components/room/peer_stage'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { P2pRoom } from '../place/place'
import { featureAt, isUnsupported } from '../place/feature'
import { stage } from '../place/stage'
import { call } from '../place/call'
import type { StageView } from '../p2p/stage_floor'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'
import { peerChannelView, peerServerView } from './helpers/server_view'

test('peer stage actions are tied to the viewed identity, live session and room seat', () => {
  const account = testAccount('hosted')
  const app = createPeerFixture(account, 'hosted')
  const room = 'club',
    ch = 'hall',
    me = 'local-key'
  const place = P2pRoom.open(app, room)
  const floor: StageView = {
    sid: 'live-session',
    status: 'live',
    on: true,
    topic: 'Discussion',
    speakers: ['moderator'],
    hands: [me],
    spotlight: [],
    muted: [],
    keptOut: [],
    invited: 'invite-id',
    moderator: false,
    manageable: [],
    scheduled: false,
    older: [],
    lowered: [],
    invitations: [me],
    muteUntil: {},
  }
  const show = (changes: Partial<StageView> = {}) => {
    app.useP2p.setState({
      me,
      ik: me,
      account: 'hosted',
      enabled: true,
      reader: false,
      voice: { room, ch },
      servers: {
        [room]: peerServerView(room, 'moderator', {
          channels: [{ ...peerChannelView(ch, 'The hall', 'voice'), perms: 2n ** 50n - 1n }],
          voice: {
            [ch]: [
              { ik: me, muted: false, deafened: false, video: false, silenced: true, unseen: true },
            ],
          },
          stages: { [ch]: { ...floor, ...changes } },
        }),
      },
    })
  }
  show()
  app.callRtc.active = () => true
  const invoked: unknown[][] = []
  app.p2pVoice.stageAction = async (...args: Parameters<typeof app.p2pVoice.stageAction>) => {
    invoked.push(args)
  }
  const feature = featureAt(stage, place)
  const controls = featureAt(call, place)
  if (isUnsupported(feature) || isUnsupported(controls)) throw new Error('No room stage')
  const here = feature.at(ch)
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PeerStageBar place={place} ch={ch} stage={here} state={here.state.get()} />
        </P2pProvider>
      </AccountProvider>
    )
  expect(here.state.get().mode).toBe('stage')
  expect(here.state.get().hands).toEqual([me])
  expect(controls.state.get().can.speak).toBe(false)
  expect(controls.state.get().can.video).toBe(false)
  const viewer = render()
  expect(viewer).toContain('Discussion')
  expect(viewer).toContain('Accept')
  expect(viewer).not.toContain('Stage controls')
  here.stageAction?.({ action: 'lower_hand' })
  expect(invoked).toEqual([[room, ch, me, 'live-session', { action: 'lower_hand' }]])
  show({ invited: null, moderator: true, speakers: [me] })
  expect(render()).toContain('Stage controls')
  expect(render()).toContain('Step down')
  show({ status: 'frozen', invited: null })
  expect(render()).toContain('Frozen')
  app.useP2p.setState({ reader: true })
  expect(render()).toBe('')
  here.stageAction?.({ action: 'raise_hand' })
  expect(invoked).toHaveLength(1)
})
