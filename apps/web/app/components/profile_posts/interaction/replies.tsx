'use client'

import { useEffect, useId, useRef, useState } from 'react'
import { ArrowLeft, Eye, EyeOff, MessageCircle, RefreshCw, Send } from 'lucide-react'
import type { ProfilePostAudience } from '../../../lib/api/gen'
import { plural } from '../../../lib/bytes'
import { useAccount, useStore } from '../../../lib/client/react'
import { accountLabel, personName } from '../../../lib/names'
import { shownUser } from '../../../lib/people'
import { useLive } from '../../../lib/place/react'
import { profileEditBlock } from '../../../lib/policy'
import { postProblem, type Post, type PostSource } from '../../../lib/profile_posts/model'
import { mayAttach, photoLimit, photoProblem } from '../../../lib/profile_posts/photo'
import { warningProblem } from '../../../lib/profile_posts/polls'
import {
  loadThread,
  publishReply,
  replyAudiences,
  type ThreadPage,
} from '../../../lib/profile_posts/replies'
import { useSocialAccess } from '../../../lib/profile_posts/social_access'
import { formatQualified } from '../../../lib/qualified'
import { Button, Chip, IconButton, Select, TextField } from '../../controls'
import { Covered } from '../../covered'
import { Row, Stack, Surface } from '../../layout'
import { Loaded, useAccountWork, useAction, useRefreshOn } from '../../loaded'
import { Name } from '../../name'
import { MessageTime } from '../../timestamp'
import { Dialog, FieldError, Masked } from '../../ui'
import { audienceLabel, PostAudience, PostText, PostTextField } from '../content'
import { HostedPicker, usePostDraft } from '../media_picker'
import { PostPhoto } from '../photo'
import { PostPoll } from './polls'

type Props = { source: PostSource; post: Post; changed?: () => void }

function ReplyForm({ source, post, changed }: Props) {
  const account = useAccount()
  const policy = useSocialAccess()
  const denied = useStore(profileEditBlock)
  const action = useAction()
  const { body, write, photo, choose: attach } = usePostDraft()
  const limit = useStore(s => (mayAttach(s, policy, 'audio') ? photoLimit(s, 'hosted') : 0))
  const max = source.kind === 'hosted' && source.imagesEnabled() ? limit : 0
  const [warning, warn] = useState('')
  const [audience, choose] = useState<ProfilePostAudience>(
    post.audience === 'private' ? 'private' : 'profile'
  )
  const description = useId()
  if (!source.viewer || !policy?.profile_posts || !policy.post_replies || denied) return null
  const choices = replyAudiences(post, policy.public_posts)
  const bodyError = postProblem(body)
  const warningError = warningProblem(warning)
  const problem = !choices.includes(audience)
    ? 'Choose a smaller audience to continue.'
    : (warningError ?? bodyError ?? (photo && photoProblem(photo, 'hosted', max)))
  return (
    <Stack
      as="form"
      gap="sm"
      look="wrap-anywhere"
      aria-label="Reply to this post"
      onSubmit={event => {
        event.preventDefault()
        if (problem) return action.fail(problem)
        void action.run(async () => {
          await publishReply(account, source, post, body, audience, warning, photo ?? undefined)
          write('')
          attach(undefined)
          warn('')
          changed?.()
        })
      }}
    >
      <Row gap="xs" wrap text="sm" ink="muted">
        Replying as
        <Name
          of={accountLabel(formatQualified(source.viewer, account.conn.host))}
          before="@"
          look="wrap-anywhere"
        />
      </Row>
      <PostTextField
        label="Your reply"
        value={body}
        disabled={action.busy}
        wrong={!!body.trim() && !!bodyError}
        onChange={write}
      />
      <TextField
        label="Content warning (optional)"
        value={warning}
        dir="auto"
        wrong={!!warningError}
        disabled={action.busy}
        onChange={event => warn(event.target.value)}
      />
      <Stack gap="xs">
        <Select
          label="Who can read your reply?"
          fill
          aria-describedby={description}
          value={audience}
          disabled={action.busy}
          onChange={event => {
            const next = choices.find(value => value === event.target.value)
            if (next) choose(next)
          }}
        >
          {choices.map(value => (
            <option key={value} value={value}>
              {audienceLabel(value, policy.post_rss)}
            </option>
          ))}
        </Select>
        <PostAudience id={description} audience={audience}>
          {audience === 'private'
            ? 'Only you will see this reply.'
            : audience === 'public'
              ? policy.guest_posts
                ? 'Guests can read this reply on your public profile.'
                : 'Guest access is off. Visitors may see public replies if guest access is enabled later.'
              : 'Signed-in readers of your profile can see this reply.'}
        </PostAudience>
      </Stack>
      <FieldError message={warningError ?? (body.trim() && problem ? problem : action.error)} />
      <Row gap="xs" justify="end" wrap>
        <HostedPicker
          source={source}
          replyTo={post.id}
          value={photo}
          choose={(file, recorded) => {
            action.fail(null)
            attach(file, recorded)
          }}
          max={max}
          busy={action.busy}
        />
        <Button
          type="submit"
          variant="filled"
          place="max-w-full"
          icon={Send}
          disabled={!!problem}
          busy={action.busy}
        >
          Post reply
        </Button>
      </Row>
    </Stack>
  )
}

function ThreadPost({ post, source, select }: Props & { select?: (id: number) => void }) {
  const [revealed, reveal] = useState<Post | null>(null)
  const guarded = !!post.content_warning || post.sensitive
  const shown = !guarded || revealed === post
  const author = useId()
  const body = useId()
  const own = source.viewer === post.author
  const count = post.stats?.replies ?? 0
  if (!post.user) return null
  return (
    <Stack as="article" aria-labelledby={author} gap="xs" place="min-w-0">
      <Row as="header" gap="xs" wrap justify="between">
        <span id={author} className="min-w-0">
          <Name of={personName(shownUser(post.user, null), own)} withUsername fit="line" />
        </span>
        <Row gap="xs" text="xs" ink="muted" wrap>
          <MessageTime ts={post.created / 1000} className="wrap-anywhere" />
          {post.edited !== null && 'Edited'}
          <PostAudience audience={post.audience} />
        </Row>
      </Row>
      {guarded && (
        <Row gap="sm" justify="between" wrap>
          <Covered what="status" dir="auto" look="text-sm wrap-anywhere">
            <Masked text={post.content_warning || 'Sensitive content'} own={own} />
          </Covered>
          <Button
            variant="tonal"
            place="max-w-full"
            icon={shown ? EyeOff : Eye}
            aria-expanded={shown}
            aria-controls={body}
            onClick={() => reveal(shown ? null : post)}
          >
            {shown ? 'Hide post' : 'Show post'}
          </Button>
        </Row>
      )}
      <Stack id={body} gap="xs" hidden={!shown}>
        {shown && (
          <>
            <PostText text={post.body} own={own} />
            {(post.image || post.media) && <PostPhoto post={post} source={source} />}
            {post.poll && <PostPoll post={post} source={source} />}
          </>
        )}
      </Stack>
      {select && (
        <Button
          place="self-start max-w-full"
          icon={MessageCircle}
          onClick={() => select(Number(post.id))}
        >
          {count ? plural(count, 'reply', 'replies') : source.viewer ? 'Reply' : 'View thread'}
        </Button>
      )}
    </Stack>
  )
}

export function ThreadContent({
  page,
  source,
  select,
  changed,
}: {
  page: ThreadPage
  source: PostSource
  select: (id: number) => void
  changed: () => void
}) {
  const title = useRef<HTMLElement>(null)
  const account = useAccount()
  useEffect(() => {
    title.current?.focus()
  }, [page.post.id])
  const first = page.ancestors[0] ?? page.post
  return (
    <Stack gap="md">
      {first.parent_unavailable && (
        <p className="text-sm text-on-surface-variant">The earlier post is unavailable.</p>
      )}
      {page.ancestors.length > 0 && (
        <Stack as="section" aria-label="Earlier posts" gap="md" divided>
          {page.ancestors.map(post => (
            <ThreadPost key={post.id} source={source} post={post} select={select} />
          ))}
        </Stack>
      )}
      <Surface tone="low" pad="md" gap="sm" radius="lg">
        <Stack as="h3" ref={title} tabIndex={-1} gap="none" text="sm" look="font-semibold">
          Selected post
        </Stack>
        <ThreadPost post={page.post} source={source} />
        <ReplyForm
          key={JSON.stringify([account.renderKey, source.viewer, source.server, page.post.id])}
          post={page.post}
          source={source}
          changed={changed}
        />
      </Surface>
      <Stack as="section" aria-label="Replies" gap="md" divided>
        <h3 className="text-sm font-semibold">Replies</h3>
        {page.replies.length === 0 && (
          <p role="status" className="text-sm text-on-surface-variant">
            No replies to show.
          </p>
        )}
        {page.replies.map(post => (
          <ThreadPost key={post.id} source={source} post={post} select={select} />
        ))}
      </Stack>
    </Stack>
  )
}

function Conversation({ source, post, changed, close }: Props & { close: () => void }) {
  const [history, move] = useState<{ id: number; before: number | null }[]>([])
  const { id, before } = history.at(-1) ?? { id: Number(post.id), before: null }
  const revision = useLive(source.revision)
  const blocked = useStore(s => s.blocked)
  const [load, request] = useAccountWork(
    (account, signal) => loadThread(account, source, id, before, signal),
    [source, revision, id, before, blocked],
    { everyMs: 60_000 }
  )
  useRefreshOn(request, { front: true })
  const select = (next: number) => move([...history, { id: next, before: null }])
  return (
    <Dialog title="Conversation" onClose={close} top>
      <Stack gap="md">
        <Row gap="sm" wrap>
          {history.length > 0 && (
            <Button icon={ArrowLeft} onClick={() => move(history.slice(0, -1))}>
              {before ? 'Newer replies' : 'Back'}
            </Button>
          )}
          <IconButton
            icon={RefreshCw}
            place="ml-auto"
            label="Refresh conversation"
            onClick={request.retry}
          />
        </Row>
        <Loaded load={load} what="this conversation">
          {page =>
            page ? (
              <>
                <ThreadContent
                  page={page}
                  source={source}
                  select={select}
                  changed={() => {
                    if (before) select(id)
                    changed?.()
                  }}
                />
                {page.next && (
                  <Button onClick={() => move([...history, { id, before: page.next }])}>
                    Older replies
                  </Button>
                )}
              </>
            ) : (
              <p role="status">This conversation is unavailable.</p>
            )
          }
        </Loaded>
      </Stack>
    </Dialog>
  )
}

export function PostReplies(props: Props) {
  const { post, source } = props
  const [open, show] = useState(false)
  const policy = useSocialAccess()
  const blocked = useStore(
    s =>
      s.blocked[post.author] ||
      s.settings.post_replies === false ||
      (!source.viewer && (s.settings.guest_posts === false || s.settings.guests_enabled === false))
  )
  const readOnly = useStore(profileEditBlock)
  const count = post.stats?.replies ?? 0
  const earlier = !!post.reply_to || post.parent_unavailable
  if (source.kind !== 'hosted' || !post.user || blocked || !post.stats) return null
  if (
    source.viewer
      ? !policy?.profile_posts || !policy.post_replies || (readOnly && !earlier && !count)
      : post.audience !== 'public' || (!earlier && !count)
  )
    return null
  return (
    <>
      <Chip
        as="action"
        variant="reaction"
        icon={MessageCircle}
        aria-haspopup="dialog"
        onClick={() => show(true)}
      >
        {count ? plural(count, 'reply', 'replies') : earlier ? 'View thread' : 'Reply'}
      </Chip>
      {open && <Conversation {...props} close={() => show(false)} />}
    </>
  )
}
