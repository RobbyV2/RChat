'use client'

import { useState } from 'react'
import { Ellipsis, ExternalLink, Flag, Heart, MessageCircle, Repeat2, Undo2 } from 'lucide-react'
import type { ApAccount, ApPost } from '../../lib/api/gen'
import type { ActivityPubClient, Interaction, Reaction } from '../../lib/activitypub/client'
import { handleOf, originalLink } from '../../lib/activitypub/model'
import { useAccount } from '../../lib/client/react'
import { openMessageLink } from '../../lib/link_open'
import { handleName } from '../../lib/names'
import { STAMP_MAX } from '../../lib/timestamps'
import { Button, IconButton, LinkButton } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { PostText } from '../profile_posts/content'
import { MessageTime } from '../timestamp'
import { DialogActions, FieldError, Masked, Note } from '../ui'
import { AccountActions, ActorName, useChange, Write } from './actions'

function When({ seconds }: { seconds: number }) {
  return Number.isSafeInteger(seconds) && Math.abs(seconds) <= STAMP_MAX ? (
    <MessageTime ts={seconds} className="text-xs wrap-anywhere text-on-surface-variant" />
  ) : null
}

type Panel = 'author' | 'booster' | 'reply' | 'report' | 'boost'

export function FederatedPost({
  client,
  post,
  update,
  reacted,
}: {
  client: ActivityPubClient
  post: ApPost
  update: (actor: ApAccount) => void
  reacted: (kind: Reaction, active: boolean) => void
}) {
  const account = useAccount()
  const change = useChange(client)
  const [panel, show] = useState<Panel | null>(null)
  const link = originalLink(post)
  const booster = post.announced_by
  const toggle = (value: Panel | null) => {
    change.clear()
    show(panel === value ? null : value)
  }
  const close = () => toggle(null)
  const react = (kind: Reaction, active: boolean) =>
    change.submit(
      () => client.react(post.id, kind, active),
      () => {
        reacted(kind, active)
        if (kind === 'announce' && active) show(current => (current === 'boost' ? null : current))
      }
    )
  return (
    <Surface as="article" tone="low" radius="lg" pad="md" gap="sm" place="min-w-0">
      {booster && (
        <Row gap="xs" text="xs" ink="muted" wrap>
          <Row as="span" gap="2xs">
            <Repeat2 size={14} aria-hidden className="shrink-0" />
            Boosted by
          </Row>
          <LinkButton
            place="min-w-0 max-w-full"
            aria-expanded={panel === 'booster'}
            onClick={() => toggle('booster')}
          >
            <Name before="@" of={handleName(handleOf(booster), false)} look="wrap-anywhere" />
          </LinkButton>
        </Row>
      )}
      {booster && panel === 'booster' && (
        <AccountActions key={booster.id} client={client} actor={booster} update={update} />
      )}
      <Row gap="xs" justify="between" align="start" wrap>
        <Stack gap="2xs" place="min-w-0 flex-1">
          <ActorName actor={post.author} />
          <Row gap="xs" wrap text="xs" ink="muted">
            <When seconds={post.published_at} />
            {post.reply_to && <span>In reply to another post</span>}
          </Row>
        </Stack>
        <IconButton
          icon={Ellipsis}
          label="Manage author"
          aria-expanded={panel === 'author'}
          onClick={() => toggle('author')}
        />
      </Row>
      {panel === 'author' && (
        <AccountActions key={post.author.id} client={client} actor={post.author} update={update} />
      )}
      <PostText text={post.body} />
      <Row as="footer" gap="2xs" wrap>
        {(client.can.like || post.liked) && (
          <Button
            icon={Heart}
            variant={post.liked ? 'tonal' : 'text'}
            aria-pressed={post.liked}
            disabled={change.busy}
            onClick={() => react('like', !post.liked)}
          >
            {post.liked ? 'Undo like' : 'Like'}
          </Button>
        )}
        {(client.can.announce || post.announced) && (
          <Button
            icon={Repeat2}
            variant={post.announced ? 'tonal' : 'text'}
            aria-pressed={post.announced}
            aria-expanded={post.announced ? undefined : panel === 'boost'}
            disabled={change.busy}
            onClick={() => (post.announced ? react('announce', false) : toggle('boost'))}
          >
            {post.announced ? 'Undo boost' : 'Boost'}
          </Button>
        )}
        {client.can.reply && (
          <Button
            icon={MessageCircle}
            aria-expanded={panel === 'reply'}
            disabled={change.busy}
            onClick={() => toggle('reply')}
          >
            Reply
          </Button>
        )}
        <Row gap="2xs" place="ml-auto" wrap>
          <IconButton
            icon={Flag}
            label="Report post"
            aria-expanded={panel === 'report'}
            disabled={change.busy}
            onClick={() => toggle('report')}
          />
          {link && (
            <IconButton
              icon={ExternalLink}
              label="Open original post"
              onClick={() => openMessageLink(account, link, null, false)}
            />
          )}
        </Row>
      </Row>
      {panel === 'boost' && !post.announced && client.can.announce && (
        <>
          <Note>Your boost is public. Other servers may keep a copy.</Note>
          <DialogActions onCancel={close} busy={change.busy} wrap>
            <Button variant="filled" busy={change.busy} onClick={() => react('announce', true)}>
              Boost publicly
            </Button>
          </DialogActions>
        </>
      )}
      {panel === 'reply' && client.can.reply && (
        <Write key="reply" client={client} action={{ reply: post }} close={close} />
      )}
      {panel === 'report' && (
        <Write key="report" client={client} action={{ report: post }} close={close} />
      )}
      <FieldError message={change.error} />
    </Surface>
  )
}

// These records still work when the original post is no longer visible.
// Never dereference a withdrawn or inaccessible object to build a preview.
export function YourInteraction({
  client,
  item,
  remove,
}: {
  client: ActivityPubClient
  item: Interaction
  remove: () => void
}) {
  const [confirm, ask] = useState(false)
  const change = useChange(client)
  const reply = item.kind === 'reply'
  const undo = () => change.submit(() => client.withdraw(item), remove, 'Withdrawal requested.')
  return (
    <Surface as="article" tone="low" pad="md" radius="lg" gap="xs">
      <Row gap="xs" wrap>
        <strong>{reply ? 'Public reply' : item.kind === 'like' ? 'Like' : 'Boost'}</strong>
        <When seconds={item.created_at} />
      </Row>
      <Covered as="p" what="address" dir="ltr" look="text-sm wrap-anywhere">
        <Masked text={item.post} />
      </Covered>
      {confirm ? (
        <>
          <Note>Withdraw your public reply? Other servers may still have a copy.</Note>
          <DialogActions onCancel={() => ask(false)} busy={change.busy} wrap focus>
            <Button variant="filled-danger" busy={change.busy} onClick={undo}>
              Withdraw reply
            </Button>
          </DialogActions>
        </>
      ) : (
        <Button
          icon={Undo2}
          busy={change.busy}
          place="self-start"
          onClick={reply ? () => ask(true) : undo}
        >
          {reply ? 'Withdraw reply' : item.kind === 'like' ? 'Undo like' : 'Undo boost'}
        </Button>
      )}
      <FieldError message={change.error} />
    </Surface>
  )
}
