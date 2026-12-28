'use client'

import Link from 'next/link'
import { useRef, useState } from 'react'
import { Eye } from 'lucide-react'
import { NO_THREADS_TEXT } from '../lib/channel_perms'
import { accountPrompt } from '../lib/features'
import { runJoinStep, type JoinStep } from '../lib/join_flow'
import { serverCalled } from '../lib/names'
import { movedText } from '../lib/p2p/dm'
import type { Compose, ComposerList, Gate } from '../lib/place/composer'
import { useLive } from '../lib/place/react'
import { time } from '../lib/platform/time'
import { errorText, useStore } from '../lib/store'
import { Button, LinkButton, TextField } from './controls'
import { useFocusAsks } from './composer_field'
import { ClosedComposer } from './composer_frame'
import { MEMBER_POSTS_OFF } from '../lib/channel_follows'
import { Dock, Row, Stack } from './layout'
import { Name } from './name'
import { ElsewhereNotice, MovingBanner } from './p2p/p2p_home'
import { useAnswered } from './replies'
import { TextComposer } from './text_composer'
import { TimedOutBar, useNow } from './timeout_dialog'
import { FieldError } from './ui'

export const NO_SEND = "You can't send messages in this channel."

// What holds a list's composer back now: the gate that stands whatever else holds, else the
// reader's timeout while it runs, else what stands without one. `shut`: something does.
export function useGate(compose: Compose) {
  const { first, until, then } = useLive(compose.gate)
  const now = useNow(until !== null && until > time().now())
  const ends = until !== null && until > now ? until : null
  const gate = first ?? (ends === null ? then : null)
  return {
    gate,
    ends: first === null ? ends : null,
    shut: gate !== null || ends !== null,
    // Whether the reader may act on what is written here at all (a timeout holds back less, and
    // so does a thread nobody may start).
    acts: first === null && (then === null || then.kind === 'noThreads'),
  }
}

const GUEST_LINES = {
  off: 'Guest posting is off here.',
  checking: 'Checking guest access…',
  paused: 'Guest posting is paused by a moderator.',
  unavailable: 'Guest posting is unavailable here.',
}

function GuestNote({ posting }: { posting: keyof typeof GUEST_LINES }) {
  const logout = useStore(s => s.logout)
  const ask = useStore(s => accountPrompt(s.settings))
  return (
    <ClosedComposer data-guest-notice>
      <p className="text-sm text-on-surface-variant">
        {GUEST_LINES[posting]}{' '}
        <Link href="/login" onClick={() => logout()} className="text-primary underline">
          {ask}
        </Link>{' '}
        to use account features.
      </p>
    </ClosedComposer>
  )
}

const locked = (line: string) => <ClosedComposer data-no-send>{line}</ClosedComposer>

// A server you read without being a member: its name and the way in.
function JoinBar({ name, compose }: { name: string; compose: Compose }) {
  const [password, setPassword] = useState('')
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)
  const [step, setStep] = useState<JoinStep>('name')
  const locked = step === 'password'
  const ready = !busy && (!locked || password.trim() !== '')

  const join = async () => {
    if (!ready) return
    setBusy(true)
    setError(null)
    const out = await runJoinStep(step, password, pw => compose.join(pw), errorText)
    if (out.done) return
    setStep(out.step)
    setError(out.error)
    setBusy(false)
  }

  return (
    <ClosedComposer data-preview-bar>
      <Stack gap="xs" place="min-w-0 flex-1">
        <Row
          as="form"
          onSubmit={e => {
            e.preventDefault()
            void join()
          }}
          gap="sm"
          wrap
        >
          <Row as="p" gap="xs" place="grow basis-48">
            <Eye size={16} className="shrink-0 text-primary" />
            <span className="min-w-0 text-sm wrap-anywhere text-on-surface-variant">
              You&apos;re previewing{' '}
              <Name of={serverCalled(name)} look="font-medium text-on-surface" />
            </span>
          </Row>
          {locked && (
            <TextField
              maxWidth={56}
              type="password"
              value={password}
              onChange={e => setPassword(e.target.value)}
              placeholder="Server password"
              named="outside"
            />
          )}
          <Button type="submit" variant="filled" size="md" disabled={!ready}>
            Join server
          </Button>
        </Row>
        <FieldError message={error} />
      </Stack>
    </ClosedComposer>
  )
}

// A guest's own field: plain text, sent as the guest.
function GuestField({ compose, list }: { compose: Compose; list: ComposerList }) {
  const { key, replying, slowUntil } = useLive(compose.state)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const clip = useStore(s => (s.forwardClip?.kind === 'link' ? s.forwardClip : undefined))
  useFocusAsks(compose, inputRef)
  const answered = useAnswered(replying?.to ?? null)
  return (
    <Dock data-guest-editor gap="sm">
      <TextComposer
        key={key}
        draftKey={key}
        inputRef={inputRef}
        linkClip={clip}
        label={list === 'thread' ? 'Reply in thread' : 'Message as a guest'}
        slowUntil={slowUntil}
        reply={answered ?? undefined}
        cancelReply={compose.cancelReply}
        send={compose.sendAsGuest}
      />
    </Dock>
  )
}

interface GateProps {
  compose: Compose
  list: ComposerList
}

function Bar({ gate, compose, list }: GateProps & { gate: Gate }) {
  switch (gate.kind) {
    case 'join':
      return <JoinBar key={gate.server} name={gate.name} compose={compose} />
    case 'guestWrite':
      return <GuestField compose={compose} list={list} />
    case 'guest':
      return <GuestNote posting={gate.posting} />
    case 'memberPostsOff':
      return (
        <ClosedComposer>
          <Row gap="sm" wrap>
            <span>{MEMBER_POSTS_OFF}.</span>
            {gate.change && <Button onClick={gate.change}>Change</Button>}
          </Row>
        </ClosedComposer>
      )
    case 'noSend':
      return locked(NO_SEND)
    case 'noThreads':
      return locked(NO_THREADS_TEXT)
    case 'threadsOff':
      return locked(gate.line)
    case 'elsewhere':
      return (
        <ClosedComposer>
          <ElsewhereNotice />
        </ClosedComposer>
      )
    case 'moved':
      return <ClosedComposer>{movedText(gate.at)}</ClosedComposer>
    case 'moving':
      return <MovingBanner bar />
    case 'out':
      return (
        <ClosedComposer data-p2p-out>
          {gate.waiting ? <span data-p2p-join-wait>{gate.line}</span> : gate.line}
          {gate.next !== null && (
            <LinkButton onClick={compose.openNext}>Open the new copy</LinkButton>
          )}
          {gate.forget && <LinkButton onClick={compose.forget}>Remove from this device</LinkButton>}
        </ClosedComposer>
      )
    case 'full':
      return <ClosedComposer role="status">{gate.line}</ClosedComposer>
    case 'noContact':
      return <ClosedComposer>This contact was removed.</ClosedComposer>
    case 'blocked':
      return (
        <ClosedComposer data-blocked>
          <span>
            You blocked <Name of={gate.name} look="font-medium" />.
            {gate.unblock ? '' : ' Remove the block to message them again.'}
          </span>
          {gate.unblock && <LinkButton onClick={compose.unblock}>Unblock</LinkButton>}
        </ClosedComposer>
      )
    case 'notMutual':
      return (
        <ClosedComposer>
          <span>
            <Name of={gate.name} look="font-medium" /> isn&apos;t a mutual contact right now.
          </span>
        </ClosedComposer>
      )
  }
}

// What stands in a composer's place while the composer itself cannot be used there, whichever
// place it is in; nothing while the composer is open.
export function ComposerGate({ compose, list }: GateProps) {
  const { gate, ends } = useGate(compose)
  if (gate !== null) return <Bar gate={gate} compose={compose} list={list} />
  return ends === null ? null : <TimedOutBar ends={ends} />
}
