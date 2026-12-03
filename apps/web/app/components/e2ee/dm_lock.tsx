'use client'
import { useEffect, useState } from 'react'
import { useShallow } from 'zustand/react/shallow'
import { Forward, Lock, LockOpen } from 'lucide-react'
import type { DmSummary, Message } from '../../lib/api/gen'
import { labelWith, unnamed } from '../../lib/label'
import { handleName, personName } from '../../lib/names'
import { asAccount } from '../../lib/people'
import type { ShownForward } from '../../lib/e2ee/content'
import { Name, useNameLabel } from '../name'
import { useStore } from '../../lib/client/react'
import { failedText } from '../../lib/e2ee/content'
import { holdParts, toggle } from '../../lib/e2ee/dm_mode'
import { P2pDm, type Place } from '../../lib/place/place'
import { dmLockOf, dmViewOf, sealedPollOf, sealedViewOf } from '../../lib/slices/e2ee'
import { Button, IconButton } from '../controls'
import { Row, Stack } from '../layout'
import { MarkdownMessage } from '../markdown_message'
import { PollCard } from '../poll_card'
import { SealedFile } from './sealed_file'
import { Dialog } from '../ui'

export const ALWAYS_ENCRYPTED = 'Always end-to-end encrypted'

// The composer's lock in a DM: on, off, or why it can't be used. A P2P DM is always encrypted.
export function DmLock({ place }: { place: Place | null }) {
  const dm = useStore(s =>
    s.view?.kind === 'dm'
      ? (s.dms.find(d => d.id === (s.view as { dmId: number }).dmId) ?? null)
      : null
  )
  if (place instanceof P2pDm)
    return (
      <span
        role="img"
        title={ALWAYS_ENCRYPTED}
        aria-label={ALWAYS_ENCRYPTED}
        data-dm-lock="always"
        className="flex size-9 shrink-0 items-center justify-center text-on-surface-variant"
      >
        <Lock size={18} />
      </span>
    )
  return dm && !dm.is_self ? <HostedDmLock dm={dm} /> : null
}

function HostedDmLock({ dm }: { dm: DmSummary }) {
  const view = useStore(useShallow(s => dmViewOf(s, dm)))
  const local = useStore(useShallow(s => dmLockOf(s, dm.id)))
  const replyEncrypted = useStore(s => !!s.replying[`d${dm.id}`]?.message.e2ee)
  const active = useStore(s => s.e2ee.device?.state === 'active')
  const loadPeer = useStore(s => s.e2eePeer)
  const setLock = useStore(s => s.e2eeDmLock)
  const showToast = useStore(s => s.showToast)
  const peer = dm.other.username
  const called = useNameLabel(personName(asAccount(dm.other, 'dm')))
  useEffect(() => {
    if (active) void loadPeer(peer).catch(() => {})
  }, [peer, active, loadPeer])
  if (!view.switchOn) return null
  const t = toggle(local, view, peer)
  const label = !view.switchOn
    ? unnamed('Encryption is turned off')
    : !view.peerHasDevice
      ? labelWith`${called} hasn't set up encryption`
      : t.on
        ? unnamed('Encrypted. Turn off for the next messages')
        : unnamed('Not encrypted. Turn on')
  return (
    <IconButton
      icon={t.on ? Lock : LockOpen}
      label={label}
      tight
      data-dm-lock={t.disabled ? 'disabled' : t.on ? 'on' : 'off'}
      disabled={t.disabled !== null}
      tone={t.on ? 'primary' : 'plain'}
      onClick={() => {
        setLock(dm.id, !t.on)
        if (t.on && replyEncrypted) showToast("Your reply won't be encrypted")
      }}
    />
  )
}

// A send that should be encrypted and can't be: send it plain this once, or keep it.
export function HoldSheet() {
  const hold = useStore(s => s.e2ee.hold)
  const setHold = useStore(s => s.e2eeHold)
  const confirm = useStore(s => s.e2eeConfirm)
  const openE2ee = useStore(s => s.e2eeDialog)
  const dm = useStore(s => (hold ? s.dms.find(d => d.id === hold.dm) : undefined))
  const unacked = useStore(s => (hold && dm ? dmViewOf(s, dm).unackedDevice : undefined))
  if (!hold) return null
  const close = () => setHold(null)
  const keep = () => {
    close()
    hold.kept?.()
  }
  const parts = holdParts(hold.reason)
  const name = dm ? <Name of={personName(asAccount(dm.other, 'dm'))} /> : hold.peer
  const anyway =
    hold.encrypted &&
    (hold.reason === 'key_changed' || hold.reason === 'new_device' || hold.reason === 'unverified')
  return (
    <Dialog title="Send without encryption?" onClose={keep} layer="confirm">
      <Stack gap="lg" data-e2ee-hold={hold.reason}>
        <p className="text-sm text-on-surface">
          {hold.reason === 'no_keypackage' ? (
            <>{name} hasn&apos;t been online for a while. This sends when they&apos;re back.</>
          ) : (
            <>
              Can&apos;t encrypt right now ({parts.named && name}
              {parts.text}). Send without encryption?
            </>
          )}
        </p>
        <Row gap="sm" justify="end" wrap>
          {dm &&
            (hold.reason === 'key_changed' ||
              hold.reason === 'new_device' ||
              hold.reason === 'unverified') && (
              <Button
                onClick={() => {
                  keep()
                  openE2ee({ kind: 'verify', user: dm.other, tab: 'emoji' })
                }}
              >
                Verify
              </Button>
            )}
          <Button onClick={keep}>Keep</Button>
          {anyway && (
            <Button
              onClick={() => {
                close()
                void confirm(
                  hold.dm,
                  hold.reason === 'new_device' && unacked
                    ? { username: hold.peer, id: unacked }
                    : undefined
                ).then(() => hold.encrypted?.())
              }}
            >
              Send encrypted
            </Button>
          )}
          <Button
            variant="filled"
            size="md"
            onClick={() => {
              close()
              hold.plain()
            }}
          >
            Send without encryption
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

const INTRO = [
  "Only you and the people in this conversation can read encrypted messages. The server can't.",
  'Encrypted messages have no link previews, and server search doesn’t find them.',
  "The instance's word filter can't see them. Moderators see one only if someone reports it.",
  'Notifications for them show no text.',
  'Your new devices read only messages sent after you approve them.',
]

// What encrypting means here, before a DM's first encrypted message.
export function IntroDialog() {
  const intro = useStore(s => s.e2ee.intro)
  const setIntro = useStore(s => s.e2eeIntro)
  const seen = useStore(s => s.e2eeIntroSeen)
  const compliance = useStore(s => !!s.settings.e2ee_compliance_key)
  const [again, setAgain] = useState(false)
  if (!intro) return null
  const close = () => setIntro(null)
  const cancel = () => {
    close()
    intro.kept?.()
  }
  return (
    <Dialog title="Send encrypted" onClose={cancel} layer="confirm">
      <Stack gap="lg" data-e2ee-intro>
        <Stack as="ul" gap="xs">
          {INTRO.map(line => (
            <li key={line} className="text-sm text-on-surface">
              {line}
            </li>
          ))}
          {compliance && (
            <li className="text-sm font-medium text-on-surface">
              A compliance archive kept by the site can read this conversation.
            </li>
          )}
        </Stack>
        <Row
          as="label"
          gap="md"
          text="sm"
          ink="strong"
          look="min-h-11 cursor-pointer"
          place="md:min-h-0"
        >
          <input type="checkbox" checked={again} onChange={e => setAgain(e.target.checked)} />
          Don&apos;t show again
        </Row>
        <Row gap="sm" justify="end" wrap>
          <Button onClick={cancel}>Cancel</Button>
          <Button
            variant="filled"
            size="md"
            onClick={() => {
              if (again) seen()
              close()
              intro.send()
            }}
          >
            Send encrypted
          </Button>
        </Row>
      </Stack>
    </Dialog>
  )
}

// An encrypted DM message, opened on this device.
// Where an encrypted forward came from: its author once the signed original checks out.
function ForwardLine({ fwd }: { fwd: ShownForward | undefined }) {
  const known = useStore(s =>
    fwd?.author ? (s.dms.find(d => d.other.username === fwd.author)?.other ?? null) : null
  )
  const name = fwd?.author
    ? known
      ? personName(asAccount(known, 'dm'))
      : handleName(fwd.author)
    : null
  return (
    <Row
      as="p"
      gap="3xs"
      ink="muted"
      text="xs"
      look="italic"
      data-e2ee-forward={name ? 'verified' : fwd ? 'unverified' : 'checking'}
    >
      <Forward size={11} aria-hidden className="shrink-0" />
      {name ? (
        <span className="min-w-0">
          Forwarded from <Name of={name} />
        </span>
      ) : fwd ? (
        'Unverified forward'
      ) : (
        'Forwarded'
      )}
    </Row>
  )
}

export function EncryptedBody({
  m,
  canDelete,
  canVote,
  event,
  editor,
}: {
  m: Message
  canDelete: boolean
  canVote: boolean
  event?: string
  editor?: React.ReactNode
}) {
  const shown = useStore(s => s.e2ee.shown[m.id])
  const edited = useStore(s => sealedViewOf(s, m)?.text ?? null)
  const poll = useStore(s => sealedPollOf(s, m)?.poll)
  const ready = useStore(s => s.e2ee.device?.state === 'active' && s.e2ee.reads)
  const open = useStore(s => s.e2eeOpen)
  const notes = useStore(s => s.e2eeNotes)
  useEffect(() => {
    if (ready && !shown) open(m)
  }, [ready, shown, open, m])
  useEffect(() => {
    if (ready) notes(m)
  }, [ready, notes, m])
  if (shown?.kind === 'ok' && poll)
    return (
      <Stack gap="2xs" data-e2ee-body="ok">
        <PollCard m={{ ...m, kind: 'poll', poll }} canVote={canVote} event={event} />
        {shown.mismatch && <p className="text-xs text-error">Sender doesn&apos;t match</p>}
      </Stack>
    )
  if (shown?.kind === 'ok')
    return (
      <Stack gap="2xs" data-e2ee-body="ok">
        {shown.inner.fwd !== undefined && <ForwardLine fwd={shown.fwd} />}
        {((edited ?? shown.text).trim() !== '' || editor) && (
          <MarkdownMessage
            message={{ ...m, content: edited ?? shown.text, no_previews: true }}
            canDelete={canDelete}
            event={event}
            editor={editor}
            canRestorePreviews={false}
          />
        )}
        {shown.inner.file !== undefined && <SealedFile m={m} file={shown.inner.file} />}
        {shown.mismatch && <p className="text-xs text-error">Sender doesn&apos;t match</p>}
      </Stack>
    )
  if (shown?.kind === 'failed')
    return (
      <Row gap="sm" data-e2ee-body="failed" wrap>
        <p className="text-sm italic text-on-surface-variant">{failedText(shown.reason)}</p>
        {shown.reason !== 'unknown_kind' && (
          <Button size="sm" onClick={() => open(m, true)}>
            Retry
          </Button>
        )}
      </Row>
    )
  return (
    <p data-e2ee-body="pending" className="text-sm italic text-on-surface-variant">
      {ready ? 'Loading encrypted message' : 'Encrypted message'}
    </p>
  )
}

// The mark by a hosted DM message: a lock when encrypted; once this DM has seen encryption,
// "Not encrypted" on plain ones.
export function EncryptionMark({ m }: { m: Message }) {
  const dm = m.dm_id
  const ever = useStore(s => (dm === null ? false : dmLockOf(s, dm).ever))
  const own = useStore(s => (dm === null ? false : !!s.e2ee.modes.own[dm]?.includes(m.id)))
  const flag = useStore(s => s.e2eeDowngraded)
  useEffect(() => {
    if (own && !m.e2ee && dm !== null) flag(dm)
  }, [own, m.e2ee, dm, flag])
  if (dm === null || m.kind !== 'user') return null
  if (m.e2ee)
    return (
      <span
        role="img"
        title="End-to-end encrypted"
        aria-label="End-to-end encrypted"
        data-e2ee-mark="lock"
        className="flex shrink-0 text-on-surface-variant"
      >
        <Lock size={12} />
      </span>
    )
  if (!ever) return null
  return (
    <span
      data-e2ee-mark="plain"
      className={`shrink-0 text-2xs ${own ? 'text-error' : 'text-on-surface-variant'}`}
    >
      Not encrypted
    </span>
  )
}
