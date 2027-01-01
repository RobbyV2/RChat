'use client'

import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import {
  AlarmClock,
  Archive,
  ArrowLeft,
  BellRing,
  Ellipsis,
  Inbox,
  LogOut,
  Pin,
  PinOff,
  Trash2,
  Volume2,
  VolumeX,
} from 'lucide-react'
import { useClock, useStore } from '../../lib/client/react'
import { whenText } from '../../lib/scheduled'
import { errorText } from '../../lib/store'
import {
  threadView,
  type LetterTimer,
  type LettersService,
  type RemoteLetterThread,
} from '../../lib/letters/remote'
import type { ForwardSelection } from '../../lib/letters/forward'
import type { LetterNode } from '../../lib/letters/types'
import { Button, IconButton } from '../controls'
import { Inset, Row, Stack, Surface } from '../layout'
import { Loaded, useAction, useSource, useRefreshWhen } from '../loaded'
import { Anchored, FieldError, PanelHeader } from '../ui'
import { PickTimeDialog } from '../scheduled'
import { LetterView } from './letter_view'
import { SaveOfflineLetter } from './offline'
import { FOLDERS, type Folder } from './mail_folders'
import type { ComposeMode } from './mail_editor'

const MOVES = {
  accept: 'Request accepted and moved to Inbox.',
  ignore: 'Request ignored.',
  archive: 'Letter archived.',
  trash: 'Letter moved to Trash.',
  restore: 'Letter moved to Inbox.',
  leave: 'You left this letter. Rejoin it in Archive.',
  rejoin: 'You rejoined this letter.',
} as const

export function MailReader({
  refresh,
  service,
  cid,
  folder,
  back,
  reply,
  read,
  changed,
}: {
  refresh: number
  service: LettersService
  cid: string
  folder: Folder
  back: () => void
  reply: (node: LetterNode, mode: ComposeMode, snapshot?: ForwardSelection) => void
  read: (cid: string) => void
  changed: (message?: string) => void
}) {
  const canOpen = useStore(
    s =>
      s.e2ee.device?.state === 'active' && s.e2ee.backup.held && s.e2ee.holdsKey && !s.e2ee.keyAlarm
  )
  const [load, source] = useSource(
    async signal => {
      const thread = await service.get(cid, signal)
      if (thread.cid !== cid) throw new Error('The selected letter could not be verified.')
      return canOpen && service.sealed ? service.sealed.read(thread) : thread
    },
    [service, cid, canOpen]
  )
  useRefreshWhen(source, refresh)
  const clock = useClock()
  const [more, setMore] = useState(false)
  const [picker, setPicker] = useState<LetterTimer | null>(null)
  const setTimer = async (field: LetterTimer, at: number | null) => {
    if (!service.timer) throw new Error('This action needs a newer server.')
    await service.timer(cid, field, at === null ? null : Math.floor(at / 1000))
    const snooze = field === 'snooze_until'
    changed(
      at === null
        ? snooze
          ? 'Moved back to Inbox.'
          : 'Follow-up canceled.'
        : `${snooze ? 'Snoozed until' : 'Follow up if no reply ·'} ${whenText(at, clock.now())}`
    )
    back()
  }
  const { busy, error, run } = useAction()
  const trigger = useRef<HTMLButtonElement>(null)
  const backButton = useRef<HTMLButtonElement>(null)
  useEffect(() => {
    backButton.current?.focus({ preventScroll: true })
  }, [cid])
  const move = (action: keyof typeof MOVES) =>
    void run(async () => {
      const fn = service[action]
      if (!fn) throw new Error('This action needs a newer server.')
      await fn(cid)
      changed(MOVES[action])
      back()
    })
  const toggle = (name: 'pin' | 'mute', value: boolean) =>
    void run(async () => {
      const fn = service[name]
      if (!fn) throw new Error('This action needs a newer server.')
      await fn(cid, value)
      setMore(false)
      source.change(thread => ({ ...thread, [name === 'pin' ? 'pinned' : 'muted']: value }))
      changed()
    })
  return (
    <Stack
      gap="none"
      data-letter-scroll=""
      place="min-h-0 min-w-0 flex-1"
      onKeyDown={e => {
        if (picker || e.key !== 'Escape' || e.nativeEvent.isComposing || e.defaultPrevented) return
        e.preventDefault()
        e.stopPropagation()
        if (more) setMore(false)
        else if (!busy) back()
      }}
    >
      <Inset as="header" pad="sm" inset="bar" gap="xs" border="bottom" place="shrink-0">
        <Row gap="xs" wrap place="mx-auto w-full max-w-3xl min-h-10 md:min-h-9">
          <Button
            ref={backButton}
            icon={ArrowLeft}
            disabled={busy}
            onClick={back}
            data-letter-back=""
          >
            Back to {FOLDERS[folder].label}
          </Button>
          {load.status === 'ready' && (
            <Loaded load={load} what="this letter" skeleton={null} hold={false}>
              {thread =>
                thread.folder !== 'requests' &&
                thread.folder !== 'trash' && (
                  <Row
                    role="group"
                    aria-label="Conversation actions"
                    gap="2xs"
                    wrap
                    justify="end"
                    place="ml-auto max-w-full"
                  >
                    {thread.folder === 'archive'
                      ? !thread.left &&
                        (thread.left === undefined ? service.rejoin : service.restore) && (
                          <IconButton
                            icon={Inbox}
                            label="Move to inbox"
                            disabled={busy}
                            onClick={() => move(thread.left === undefined ? 'rejoin' : 'restore')}
                          />
                        )
                      : service.archive && (
                          <IconButton
                            icon={Archive}
                            label="Archive"
                            disabled={busy}
                            onClick={() => move('archive')}
                          />
                        )}
                    {(service.pin ||
                      service.trash ||
                      service.mute ||
                      (!thread.left &&
                        (service.leave ||
                          (service.timer && thread.snooze_until !== undefined)))) && (
                      <IconButton
                        ref={trigger}
                        icon={Ellipsis}
                        label="More letter actions"
                        aria-expanded={more}
                        aria-haspopup="dialog"
                        onClick={() => setMore(!more)}
                      />
                    )}
                  </Row>
                )
              }
            </Loaded>
          )}
        </Row>
        <FieldError message={error} />
      </Inset>
      <Surface
        tone="plain"
        radius="none"
        pad="sm"
        gap="sm"
        place="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain"
      >
        <Loaded load={load} what="this letter">
          {thread => (
            <Stack gap="sm" place="mx-auto w-full max-w-3xl shrink-0">
              {thread.folder === 'requests' ? (
                <Surface tone="secondary" pad="md" gap="xs">
                  <p className="text-sm">Accept this request to move it to your inbox and reply.</p>
                  <Row gap="xs" wrap>
                    <Button variant="filled" disabled={busy} onClick={() => move('accept')}>
                      Accept
                    </Button>
                    <Button variant="danger" disabled={busy} onClick={() => move('ignore')}>
                      Ignore
                    </Button>
                  </Row>
                </Surface>
              ) : thread.folder === 'trash' || thread.left ? (
                <Surface tone="secondary" pad="md" gap="xs">
                  <p className="text-sm">
                    {thread.left
                      ? 'You left this letter and won’t receive replies.'
                      : 'This letter is in Trash.'}
                  </p>
                  <Button
                    icon={Inbox}
                    place="self-start"
                    variant="tonal"
                    disabled={busy}
                    onClick={() => move(thread.left ? 'rejoin' : 'restore')}
                  >
                    {thread.left ? 'Rejoin' : 'Move to inbox'}
                  </Button>
                </Surface>
              ) : null}
              {thread.snooze_until != null && (
                <Surface tone="secondary" gap="xs" pad="sm">
                  <span className="text-sm">
                    Snoozed until {whenText(thread.snooze_until * 1000, clock.now())}
                  </span>
                  <Button
                    disabled={busy}
                    place="self-start"
                    onClick={() => void run(() => setTimer('snooze_until', null))}
                  >
                    Unsnooze
                  </Button>
                </Surface>
              )}
              {thread.follow_up_at != null && (
                <Surface tone="secondary" gap="xs" pad="sm">
                  {thread.follow_up_at * 1000 <= clock.now() ? (
                    <span className="text-sm">Time to follow up. No reply arrived.</span>
                  ) : (
                    <>
                      <span className="text-sm">
                        Follow up if no reply · {whenText(thread.follow_up_at * 1000, clock.now())}
                      </span>
                      <Button
                        disabled={busy}
                        place="self-start"
                        onClick={() => void run(() => setTimer('follow_up_at', null))}
                      >
                        Cancel follow-up
                      </Button>
                    </>
                  )}
                </Surface>
              )}
              {picker && (
                <PickTimeDialog
                  title={picker === 'snooze_until' ? 'Snooze letter' : 'Follow up if no reply'}
                  confirm={picker === 'snooze_until' ? 'Snooze' : 'Set follow-up'}
                  verb={picker === 'snooze_until' ? 'Returns' : 'Reminds you'}
                  note={
                    picker === 'snooze_until'
                      ? 'This letter returns to Inbox at the chosen time or when someone replies. Replaces any follow-up.'
                      : 'If nobody replies, this letter appears unread in Inbox at the chosen time. Replaces any snooze.'
                  }
                  previous={thread[picker] != null ? thread[picker] * 1000 : undefined}
                  onPick={async at => {
                    try {
                      await setTimer(picker, at)
                      return null
                    } catch (e) {
                      return errorText(e)
                    }
                  }}
                  onClose={() => setPicker(null)}
                />
              )}
              {more && (
                <Anchored
                  anchor={{ el: trigger, align: 'end' }}
                  label="More letter actions"
                  onClose={() => setMore(false)}
                  isolated
                  raised
                >
                  <PanelHeader
                    icon={Ellipsis}
                    title="Letter actions"
                    closeTitle="Close actions"
                    onClose={() => setMore(false)}
                  />
                  <Inset pad="sm" gap="2xs">
                    {service.pin && (
                      <Button
                        align="start"
                        icon={thread.pinned ? PinOff : Pin}
                        disabled={busy}
                        onClick={() => toggle('pin', !thread.pinned)}
                      >
                        {thread.pinned ? 'Unpin' : 'Pin'}
                      </Button>
                    )}
                    {service.mute && (
                      <Button
                        align="start"
                        icon={thread.muted ? Volume2 : VolumeX}
                        disabled={busy}
                        onClick={() => toggle('mute', !thread.muted)}
                      >
                        {thread.muted ? 'Unmute' : 'Mute'}
                      </Button>
                    )}
                    {!thread.left && service.timer && thread.snooze_until !== undefined && (
                      <>
                        <Button
                          align="start"
                          icon={AlarmClock}
                          aria-keyshortcuts="S"
                          disabled={busy}
                          onClick={() => {
                            setMore(false)
                            setPicker('snooze_until')
                          }}
                        >
                          {thread.snooze_until == null ? 'Snooze' : 'Change snooze'}
                        </Button>
                        <Button
                          align="start"
                          icon={BellRing}
                          disabled={busy}
                          onClick={() => {
                            setMore(false)
                            setPicker('follow_up_at')
                          }}
                        >
                          {thread.follow_up_at == null
                            ? 'Follow up if no reply'
                            : 'Change follow-up'}
                        </Button>
                      </>
                    )}
                    {service.trash && (
                      <Button
                        align="start"
                        icon={Trash2}
                        disabled={busy}
                        onClick={() => move('trash')}
                      >
                        Move to trash
                      </Button>
                    )}
                    {!thread.left && service.leave && (
                      <Button
                        align="start"
                        icon={LogOut}
                        disabled={busy}
                        onClick={() => move('leave')}
                      >
                        Leave letter
                      </Button>
                    )}
                  </Inset>
                </Anchored>
              )}
              <Thread
                thread={thread}
                retry={() => source.refresh()}
                service={service}
                read={read}
                snooze={
                  !busy &&
                  !picker &&
                  service.timer &&
                  thread.snooze_until !== undefined &&
                  !thread.left &&
                  thread.folder !== 'requests' &&
                  thread.folder !== 'trash'
                    ? () => setPicker('snooze_until')
                    : undefined
                }
                reply={
                  busy || thread.left || thread.folder === 'trash' || thread.folder === 'requests'
                    ? undefined
                    : reply
                }
              />
            </Stack>
          )}
        </Loaded>
      </Surface>
    </Stack>
  )
}

function Thread({
  retry,
  thread,
  service,
  read,
  reply,
  snooze,
}: {
  thread: RemoteLetterThread
  retry: () => void
  service: LettersService
  read: (cid: string) => void
  reply?: (node: LetterNode, mode: ComposeMode, snapshot?: ForwardSelection) => void
  snooze?: () => void
}) {
  const conversation = useMemo(() => threadView(thread), [thread])
  const { error, run } = useAction()
  const { cid, unread } = thread
  const markRead = useCallback(() => {
    if (!unread || !service.markRead) return
    void run(async () => {
      await service.markRead?.(cid)
      read(cid)
    })
  }, [cid, unread, read, run, service])
  useEffect(markRead, [markRead])
  return (
    <>
      {error && (
        <Row gap="xs" wrap>
          <span role="alert" className="text-sm text-error">
            Couldn’t mark this letter as read.
          </span>
          <Button onClick={markRead}>Try again</Button>
        </Row>
      )}
      <LetterView
        conversation={conversation}
        onSnooze={snooze}
        onForward={
          service.forward && reply
            ? (node, snapshot) => reply(node, 'forward', snapshot)
            : undefined
        }
        mail={service.sealed}
        retry={retry}
        onReply={
          reply
            ? (id, mode) => {
                const node = conversation.nodes.find(item => item.id === id)
                if (node) reply(node, mode)
              }
            : undefined
        }
      />
      <SaveOfflineLetter thread={thread} />
    </>
  )
}
