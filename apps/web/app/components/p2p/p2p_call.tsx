'use client'
import { Button } from '../controls'
import { CallSplit, useCallMenu } from '../call_buttons'
import { Name, useNameLabel } from '../name'
import { labelWith, type NameValue, notAName } from '../../lib/names'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { Phone, PhoneOff, Video } from 'lucide-react'
import { useStore } from '../../lib/store'
import { roomSwitches } from '../../lib/place/features'
import { CALL_ELSEWHERE } from '../../lib/p2p/app'
import { Row, Surface } from '../layout'

// Call and Video for a P2P contact. A call with a contact is always direct; the chevron offers
// a relay of the user's own for this call only, as in instance DMs.
function SplitCall({ peer, video, why }: { peer: string; video: boolean; why: string | null }) {
  const identity = useP2pApp()!
  const { p2pCall } = identity

  const { open, menu } = useCallMenu({ kind: 'p2p_call', peer, video }, identity)
  return (
    <CallSplit
      video={video}
      title={
        why === null ? (video ? 'Video call, direct (P2P)' : 'Call, direct (P2P)') : notAName(why)
      }
      p2p
      off={why !== null}
      open={open}
      onStart={() => void p2pCall.start(peer, video)}
      onMenu={menu}
    />
  )
}

// The header's call buttons, or why there are none right now.
function P2pCallButtonsBody({
  peer,
  name,
  online,
  canCall,
}: {
  peer: string
  name: NameValue
  online: boolean
  canCall: boolean
}) {
  const called = useNameLabel(name, 'This contact')
  const video = useStore(s => roomSwitches(null, s.settings).part('video') !== null)
  const elsewhere = useP2p(s => s.reader || s.elsewhere)
  const there = useP2p(s => s.callElsewhere)
  const busy = useP2p(
    s => s.call?.peer === peer || (s.call?.dir === 'in' && s.call.state === 'ringing')
  )
  if (elsewhere && there)
    return (
      <Surface
        data-call-elsewhere
        as="span"
        pad="sm"
        inset="chip"
        tone="high"
        radius="full"
        text="xs"
        ink="muted"
      >
        {CALL_ELSEWHERE}
      </Surface>
    )
  const why = elsewhere
    ? 'P2P is open in another tab'
    : !canCall
      ? 'Calls need a mutual contact'
      : busy
        ? 'Already in a call'
        : !online
          ? labelWith`${called} is offline`
          : null
  return (
    <Row gap="2xs">
      <SplitCall peer={peer} video={false} why={why} />
      {video && <SplitCall peer={peer} video why={why} />}
    </Row>
  )
}

// An incoming call in the open conversation: always here, also when its ringing is quiet.
function IncomingCallBarBody({ room, name }: { room: string; name: NameValue }) {
  const identity = useP2pApp()!
  const { p2pCall } = identity

  const c = useP2p(s => (s.call?.room === room ? s.call : null))
  const accepting = useP2p(s => s.callAccepting)
  if (!c || c.dir !== 'in' || c.state !== 'ringing') return null
  return (
    <Surface
      role="status"
      data-p2p-incoming
      pad="lg"
      inset="bar"
      tone="base"
      radius="none"
      border="bottom"
      place="shrink-0"
    >
      <Row gap="md" wrap>
        <Row as="span" gap="sm" place="flex-1">
          {c.video ? (
            <Video size={16} className="shrink-0 text-status-green" aria-hidden />
          ) : (
            <Phone size={16} className="shrink-0 text-status-green" aria-hidden />
          )}
          <span className="min-w-0 truncate text-sm">
            <Name of={name} look="font-medium" />{' '}
            {c.video ? 'is video calling you' : 'is calling you'}
          </span>
        </Row>
        <Row as="span" gap="xs">
          <Button
            variant="accept"
            icon={Phone}
            title="Accept"
            disabled={accepting}
            onClick={() => void p2pCall.accept()}
          >
            Accept
          </Button>
          <Button
            variant="filled-danger"
            icon={PhoneOff}
            title="Decline"
            onClick={() => p2pCall.decline()}
          >
            Decline
          </Button>
        </Row>
      </Row>
    </Surface>
  )
}

export const P2pCallButtons = withP2pIdentity(P2pCallButtonsBody)
export const IncomingCallBar = withP2pIdentity(IncomingCallBarBody)
