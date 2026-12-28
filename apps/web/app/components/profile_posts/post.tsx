'use client'

import { useEffect, useId, useRef, useState } from 'react'
import { Eye, EyeOff, Globe, Lock, Pencil, Sparkles, Trash2, UserRound, Users } from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { useP2p } from '../../lib/client/p2p_react'
import { accountLabel, handleName, p2pKey, p2pName, personName } from '../../lib/names'
import { displayName } from '../../lib/p2p/contacts'
import { identityPerson, shownUser } from '../../lib/people'
import { profileEditBlock } from '../../lib/policy'
import { formatQualified } from '../../lib/qualified'
import { AUDIENCES, type Post, type PostSource } from '../../lib/profile_posts/model'
import { Button, IconButton, LinkButton } from '../controls'
import { Covered } from '../covered'
import { FaceAvatar } from '../face_avatar'
import { Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { MessageTime } from '../timestamp'
import { DialogActions, FieldError, Masked } from '../ui'
import { PostInteractions } from './interactions'
import { PostPhoto } from './photo'
import { PostLink } from './share'

export { PostEditor } from './composer'

export function PeerAuthor({ ik }: { ik: string }) {
  const own = useP2p(s => s.me === ik)
  const name = useP2p(s => s.name)
  const contact = useP2p(s => s.contacts.find(c => c.ik === ik))
  return (
    <Row as="span" gap="xs" place="min-w-0">
      <Name
        of={p2pName(own ? name : contact ? displayName(contact) : 'P2P identity', own)}
        look="truncate"
      />
      <Name of={p2pKey(ik.slice(0, 8))} look="truncate font-mono text-xs text-on-surface-variant" />
    </Row>
  )
}

export function ViewingAs({ source }: { source: PostSource }) {
  const account = useAccount()
  if (!source.viewer) return null
  return (
    <Row gap="xs" look="text-sm text-on-surface-variant" wrap>
      {source.kind === 'peer' ? 'P2P identity' : 'Account'}
      {source.kind === 'peer' ? (
        <PeerAuthor ik={source.viewer} />
      ) : (
        <Name
          of={accountLabel(formatQualified(source.viewer, account.conn.host))}
          before="@"
          dir="ltr"
          look="wrap-anywhere"
        />
      )}
    </Row>
  )
}

export type OpenAuthor = (post: Post, anchor: HTMLElement) => void

// Mount the account or contact picture only when the author comes into view.
// Keeping the slot fixed avoids moving the author link as the picture loads.
function PostAvatar({ post, peer }: { post: Post; peer: boolean }) {
  const slot = useRef<HTMLSpanElement>(null)
  const [visible, show] = useState(false)
  const hidden = useStore(s => s.streamer || (!peer && s.blocked[post.author] === true))
  useEffect(() => {
    if (!slot.current) return
    if (typeof IntersectionObserver === 'undefined') return show(true)
    const observer = new IntersectionObserver(entries => {
      if (entries.some(entry => entry.isIntersecting)) {
        show(true)
        observer.disconnect()
      }
    })
    observer.observe(slot.current)
    return () => observer.disconnect()
  }, [])
  const person = peer
    ? identityPerson(post.author, 'contact')
    : post.user && shownUser(post.user, null)
  return (
    <Row
      ref={slot}
      as="span"
      gap="none"
      justify="center"
      aria-hidden
      place="size-10 shrink-0"
      look="rounded-full bg-surface-container-high text-on-surface-variant"
    >
      {visible && !hidden && person ? (
        <FaceAvatar peer={peer} person={person} size={40} />
      ) : (
        <UserRound size={20} />
      )}
    </Row>
  )
}

type CardProps = {
  source: PostSource
  post: Post
  open: OpenAuthor
  edit?: (post: Post) => void
  changed?: () => void
}

function usePostVisibility(source: PostSource, post: Post) {
  const session = useAccount().lifetime.sessionMark()
  const [revealed, reveal] = useState<{
    post: Post
    source: PostSource
    session: AbortSignal
  } | null>(null)
  const warning = post.content_warning?.trim()
  const guarded = !!warning || !!post.sensitive
  const shown =
    !guarded ||
    (revealed?.post === post &&
      revealed.source === source &&
      revealed.session === session &&
      !session.aborted)
  return { warning, guarded, shown, toggle: () => reveal(shown ? null : { post, source, session }) }
}

function PostBody({
  source,
  post,
  changed,
  visibility,
}: Pick<CardProps, 'post' | 'source' | 'changed'> & {
  visibility: ReturnType<typeof usePostVisibility>
}) {
  const { warning, guarded, shown, toggle } = visibility
  const own = post.author === source.viewer
  const bodyId = useId()
  return (
    <>
      {guarded && (
        <Row gap="sm" justify="between" wrap>
          <Stack gap="3xs" place="grow basis-40">
            <span className="text-sm font-medium">
              {warning ? 'Content warning' : 'Sensitive content'}
            </span>
            {warning && (
              <Covered what="status" dir="auto" look="text-sm wrap-anywhere">
                <Masked text={warning} own={own} />
              </Covered>
            )}
          </Stack>
          <Button
            variant="tonal"
            place="max-w-full"
            icon={shown ? EyeOff : Eye}
            aria-controls={bodyId}
            aria-expanded={shown}
            onClick={toggle}
          >
            {shown ? 'Hide post' : 'Show post'}
          </Button>
        </Row>
      )}
      <Stack id={bodyId} gap="sm" hidden={!shown}>
        {shown && (
          <>
            {post.recommendation && (
              <Row gap="xs" text="xs" ink="muted">
                <Sparkles size={14} aria-hidden className="shrink-0" />
                <Covered what="preview" look="wrap-anywhere">
                  <span className="sr-only">Recommended because </span>
                  <Masked text={post.recommendation} />
                </Covered>
              </Row>
            )}
            <Covered
              as="p"
              what="status"
              dir="auto"
              look="text-base leading-relaxed whitespace-pre-wrap wrap-anywhere"
            >
              <Masked text={post.body} own={own} />
            </Covered>
            {(post.image || post.media) && <PostPhoto source={source} post={post} />}
            {source.kind === 'hosted' && (
              <PostInteractions post={post} source={source} changed={changed} />
            )}
          </>
        )}
      </Stack>
    </>
  )
}

export function PostCard({ source, post, open, edit, changed }: CardProps) {
  const account = useAccount()
  const visibility = usePostVisibility(source, post)
  const [pending, confirm] = useState<{ source: PostSource; post: Post } | null>(null)
  const deleting = pending?.source === source && pending.post === post
  const action = useAction()
  const own = post.author === source.viewer
  const mayChange = useStore(
    s =>
      !s.guest &&
      !s.signedOut &&
      !s.authExpired &&
      (source.kind === 'peer' || (s.me?.username === source.viewer && !profileEditBlock(s)))
  )
  const authorId = useId()
  const confirmationId = useId()
  const removeButton = useRef<HTMLButtonElement>(null)
  const peer = source.kind === 'peer'
  const AudienceIcon =
    post.audience === 'public'
      ? Globe
      : post.audience === 'profile' || post.audience === 'contacts'
        ? Users
        : Lock
  const read = () => {
    action.fail(null)
    confirm(null)
    removeButton.current?.focus()
  }
  return (
    <Surface as="article" aria-labelledby={authorId} gap="sm" tone="low" radius="lg" pad="md">
      <Row as="header" gap="sm" justify="between" wrap>
        <LinkButton
          tone="strong"
          place="min-w-0 max-w-full"
          onClick={e => open(post, e.currentTarget)}
        >
          <span className="sr-only">Open profile for </span>
          <Row as="span" gap="sm" id={authorId}>
            <PostAvatar post={post} peer={peer} />
            {peer ? (
              <PeerAuthor ik={post.author} />
            ) : (
              <Stack as="span" gap="none">
                {post.user && (
                  <Name
                    of={personName(shownUser(post.user, null), own)}
                    fit
                    look="truncate"
                    dir="auto"
                  />
                )}
                <Name
                  of={handleName(formatQualified(post.author, account.conn.host), own)}
                  before="@"
                  fit
                  dir="ltr"
                  look="truncate text-sm font-normal text-on-surface-variant"
                />
              </Stack>
            )}
          </Row>
        </LinkButton>
        <Row as="span" gap="xs" wrap text="xs" ink="muted">
          <MessageTime ts={post.created / 1000} className="wrap-anywhere" />
          {post.edited !== null && <span>Edited</span>}
        </Row>
      </Row>
      <PostBody source={source} post={post} changed={changed} visibility={visibility} />
      <Row as="footer" gap="xs" justify="between" wrap>
        <Row as="span" gap="xs" text="xs" ink="muted">
          <AudienceIcon size={14} aria-hidden className="shrink-0" />
          <span className="wrap-anywhere">
            {post.audience === 'public' ? 'Public' : AUDIENCES[post.audience]}
          </span>
        </Row>
        <Row gap="2xs" wrap>
          <PostLink source={source} post={post} shown={visibility.shown} />
          {own && mayChange && (
            <>
              {edit && (
                <IconButton
                  icon={Pencil}
                  label="Edit post"
                  disabled={deleting}
                  onClick={() => edit(post)}
                />
              )}
              <IconButton
                ref={removeButton}
                icon={Trash2}
                label="Delete post"
                tone="danger"
                aria-expanded={deleting}
                aria-controls={deleting ? confirmationId : undefined}
                disabled={action.busy}
                onClick={() => (deleting ? read() : confirm({ source, post }))}
              />
            </>
          )}
        </Row>
      </Row>
      {own && mayChange && deleting && (
        <Stack
          id={confirmationId}
          role="group"
          aria-label="Confirm deletion"
          gap="xs"
          onKeyDown={event => {
            if (event.key !== 'Escape' || action.busy) return
            event.preventDefault()
            event.stopPropagation()
            read()
          }}
        >
          <p className="text-sm">Delete this post? Its link will stop working.</p>
          <FieldError message={action.error} />
          <DialogActions onCancel={read} busy={action.busy} focus wrap>
            <Button
              variant="filled-danger"
              busy={action.busy}
              onClick={() =>
                void action.run(async () => {
                  await source.remove(post)
                  changed?.()
                })
              }
            >
              Delete post
            </Button>
          </DialogActions>
        </Stack>
      )}
    </Surface>
  )
}
