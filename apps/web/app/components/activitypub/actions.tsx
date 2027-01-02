'use client'

import { useState } from 'react'
import { Ban, Flag, Send, UserMinus, UserPlus, Volume2, VolumeX } from 'lucide-react'
import type { ApAccount, ApPost } from '../../lib/api/gen'
import type { ActivityPubClient } from '../../lib/activitypub/client'
import { handleOf, textIssue } from '../../lib/activitypub/model'
import { useAccount } from '../../lib/client/react'
import { handleName, personCalled } from '../../lib/names'
import { errorText } from '../../lib/store'
import { Button, Pill } from '../controls'
import { ActionGrid, Row, Stack } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { PostTextField } from '../profile_posts/content'
import { DialogActions, FieldError, Note } from '../ui'

export function useChange(client: ActivityPubClient) {
  const account = useAccount()
  const { busy, error, run, fail } = useAction()
  function submit<T>(work: () => Promise<T>, done: (result: T) => void, notice?: string) {
    void run(
      async () => {
        const result = await work()
        if (!client.current()) return
        done(result)
        if (notice) account.store.getState().showToast(notice)
      },
      { guard: account.lifetime.inSession, text: errorText }
    )
  }
  return { busy, error, submit, clear: () => fail(null) }
}

export function ActorName({ actor }: { actor: ApAccount }) {
  return (
    <Stack as="span" gap="none" place="min-w-0">
      {actor.name && actor.name !== actor.username && (
        <Name
          as="strong"
          dir="auto"
          of={personCalled(actor.name, null, false)}
          look="wrap-anywhere"
        />
      )}
      <Name
        before="@"
        dir="ltr"
        of={handleName(handleOf(actor), false)}
        look="text-sm wrap-anywhere text-on-surface-variant"
      />
    </Stack>
  )
}

type TextAction = { reply: ApPost } | { report: ApAccount | ApPost }

// Public replies and local reports must never share a draft or submit target.
export function Write({
  client,
  action,
  close,
}: {
  client: ActivityPubClient
  action: TextAction
  close: () => void
}) {
  const [text, edit] = useState('')
  const change = useChange(client)
  const reply = 'reply' in action
  const issue = textIssue(text)
  return (
    <Stack
      as="form"
      gap="sm"
      onSubmit={event => {
        event.preventDefault()
        if (issue) return
        if ('reply' in action)
          change.submit(() => client.reply(action.reply, text), close, 'Public reply queued.')
        else
          change.submit(
            () => client.report(action.report, text),
            close,
            'Report sent to your moderators.'
          )
      }}
      onKeyDown={event => {
        if (event.key === 'Escape' && !change.busy && !event.nativeEvent.isComposing) {
          event.stopPropagation()
          close()
        }
      }}
    >
      <PostTextField
        label={reply ? 'Public reply' : 'Reason for reporting'}
        value={text}
        autoFocus
        disabled={change.busy}
        wrong={!!text.trim() && !!issue}
        hint={
          reply
            ? 'Anyone can read this reply. Other servers may keep a copy.'
            : 'Only moderators on your server receive this report.'
        }
        onChange={value => {
          change.clear()
          edit(value)
        }}
      />
      <FieldError message={text.trim() && issue ? issue : change.error} />
      <DialogActions onCancel={close} busy={change.busy} wrap>
        <Button
          type="submit"
          icon={reply ? Send : Flag}
          place="max-w-full"
          disabled={!!issue}
          busy={change.busy}
          variant="filled"
        >
          {reply ? 'Reply publicly' : 'Send report'}
        </Button>
      </DialogActions>
    </Stack>
  )
}

export function AccountActions({
  client,
  actor,
  update,
}: {
  client: ActivityPubClient
  actor: ApAccount
  update: (actor: ApAccount) => void
}) {
  const change = useChange(client)
  const [panel, show] = useState<'block' | 'report' | null>(null)
  const close = () => {
    change.clear()
    show(null)
  }
  const following = actor.following !== 'none'
  const pending = actor.following === 'pending'
  const block = () =>
    change.submit(
      () => client.moderate(actor, 'block', !actor.blocked),
      next => {
        show(null)
        update(next)
      },
      actor.blocked ? 'Account unblocked.' : 'Account blocked.'
    )
  return (
    <Stack gap="xs">
      {(actor.blocked || following || actor.muted) && (
        <Row gap="xs" wrap>
          {actor.blocked ? (
            <Pill tone="danger">Blocked</Pill>
          ) : (
            <>
              {following && <Pill tone="primary">{pending ? 'Request pending' : 'Following'}</Pill>}
              {actor.muted && <Pill>Muted</Pill>}
            </>
          )}
        </Row>
      )}
      <ActionGrid label="Account actions" mixedTones>
        {!actor.blocked && (
          <>
            {(following || client.can.follow) && (
              <Button
                variant={following ? 'text' : 'tonal'}
                icon={following ? UserMinus : UserPlus}
                disabled={change.busy}
                onClick={() => change.submit(() => client.follow(actor, !following), update)}
              >
                {pending ? 'Cancel request' : following ? 'Unfollow' : 'Follow'}
              </Button>
            )}
            <Button
              icon={actor.muted ? Volume2 : VolumeX}
              disabled={change.busy}
              onClick={() =>
                change.submit(
                  () => client.moderate(actor, 'mute', !actor.muted),
                  update,
                  actor.muted ? 'Account unmuted.' : 'Account muted.'
                )
              }
            >
              {actor.muted ? 'Unmute' : 'Mute'}
            </Button>
          </>
        )}
        <Button
          icon={Ban}
          variant={actor.blocked ? 'text' : 'danger'}
          aria-expanded={actor.blocked ? undefined : panel === 'block'}
          disabled={change.busy}
          onClick={() => (actor.blocked ? block() : panel === 'block' ? close() : show('block'))}
        >
          {actor.blocked ? 'Unblock' : 'Block'}
        </Button>
        {client.can.receive && !actor.blocked && (
          <Button
            icon={Flag}
            disabled={change.busy}
            aria-expanded={panel === 'report'}
            onClick={() => (panel === 'report' ? close() : show('report'))}
          >
            Report account
          </Button>
        )}
      </ActionGrid>
      {panel === 'block' && (
        <>
          <Note>Blocking hides this account and ends follows. Unblocking won’t restore them.</Note>
          <DialogActions onCancel={close} busy={change.busy} wrap focus>
            <Button variant="filled-danger" busy={change.busy} onClick={block}>
              Block account
            </Button>
          </DialogActions>
        </>
      )}
      {panel === 'report' && <Write client={client} action={{ report: actor }} close={close} />}
      <FieldError message={change.error} />
    </Stack>
  )
}
