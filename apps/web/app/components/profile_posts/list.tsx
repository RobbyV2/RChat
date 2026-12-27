'use client'

import { useLayoutEffect, useRef, useState } from 'react'
import { ArrowUp, Link2, PenLine, RefreshCw } from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { copyText } from '../../lib/clipboard'
import { handleName } from '../../lib/names'
import { useLive } from '../../lib/place/react'
import { profileEditBlock, siteDefaults } from '../../lib/policy'
import { profilePath } from '../../lib/profile_posts/links'
import type { Post, PostPage, PostSource, PostView } from '../../lib/profile_posts/model'
import {
  socialAccess,
  useSocialAccess,
  type SocialPolicy,
} from '../../lib/profile_posts/social_access'
import { Button, IconButton } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useRefreshOn, useSource } from '../loaded'
import { useNameLabel } from '../name'
import { BrowsePages, Follow } from './browse'
import { ProfileRss } from './channel_rss'
import { PostCard, PostEditor, ViewingAs, type OpenAuthor } from './post'

interface Props {
  source: PostSource
  view: PostView
  open: OpenAuthor
  compose?: boolean
}

type Access = Pick<SocialPolicy, 'profile_posts' | 'post_follows' | 'post_rss' | 'social_feed'>

export function PostList(props: Props) {
  const { source, view } = props
  const key = JSON.stringify([source.kind, source.viewer, source.server, view?.author, view?.id])
  return source.kind === 'peer' ? (
    <Browser key={key} {...props} canWrite />
  ) : (
    <HostedList key={key} {...props} />
  )
}

function HostedList(props: Props) {
  const access = useSocialAccess()
  const denied = useStore(profileEditBlock)
  const { source, view } = props
  if (
    !view &&
    !(source.viewer && access?.profile_posts && access.social_feed && access.post_follows)
  )
    return <p role="status">The Following feed is unavailable.</p>
  // A public profile or permalink has its own guest and audience checks.
  // Never ask for the viewer's feed or grant account actions to a guest.
  if (source.viewer && !access?.profile_posts)
    return <p role="status">These posts are unavailable.</p>
  return (
    <Browser
      {...props}
      access={access}
      canWrite={!!source.viewer && !!access?.profile_posts && !denied}
    />
  )
}

function Browser({
  source,
  view,
  open,
  compose = false,
  access,
  canWrite,
}: Props & { access?: Access | null; canWrite: boolean }) {
  const [cursors, move] = useState<string[]>([])
  const [writing, write] = useState<Post | 'new' | null>(compose ? 'new' : null)
  const top = useRef<HTMLElement>(null)
  const editor = useRef(false)
  const revision = useLive(source.revision)
  const before = cursors.at(-1) ?? null
  const own = source.viewer === view?.author
  const [load, request] = useSource(
    signal => source.load(view, before, signal),
    [source, view?.author, view?.id, before, revision],
    source.kind === 'hosted' ? { everyMs: 60_000 } : undefined
  )
  useRefreshOn(request, { front: true })
  const focus = () => top.current?.focus()
  const turn = (cursors: string[]) => {
    focus()
    move(cursors)
  }
  const editing = own && canWrite && writing !== null
  useLayoutEffect(() => {
    if (editor.current && !editing && document.activeElement === document.body) focus()
    editor.current = editing
  }, [editing])
  const what = view?.id ? 'this post' : view ? 'profile posts' : 'the Following feed'
  return (
    <Stack
      as="section"
      aria-label={view?.id ? 'Post' : view ? 'Profile posts' : 'Following'}
      gap="md"
      look="wrap-anywhere"
    >
      <Row
        ref={top}
        tabIndex={-1}
        role="group"
        aria-label="Post controls"
        gap="sm"
        justify="between"
        wrap
      >
        {source.viewer ? (
          <ViewingAs source={source} />
        ) : (
          <span className="text-sm text-on-surface-variant">Public posts only</span>
        )}
        {before && !editing && (
          <span role="status" className="text-sm">
            Page {cursors.length + 1}
          </span>
        )}
        {!editing &&
          (before ? (
            <Button icon={ArrowUp} place="ml-auto max-w-full" onClick={() => turn([])}>
              Back to latest
            </Button>
          ) : (
            <IconButton
              icon={RefreshCw}
              label="Refresh posts"
              place="ml-auto"
              onClick={request.retry}
            />
          ))}
      </Row>
      {editing && writing ? (
        <PostEditor
          source={source}
          original={writing === 'new' ? undefined : writing}
          cancel={() => write(null)}
          saved={() => {
            if (writing === 'new') move([])
            write(null)
          }}
        />
      ) : (
        <Loaded load={load} what={what}>
          {page => (
            <>
              <ProfilePage
                source={source}
                view={view}
                open={open}
                page={page}
                access={access}
                write={canWrite ? write : undefined}
                older={!!before}
                focus={focus}
                refresh={request.refresh}
              />
              <BrowsePages cursors={cursors} next={page?.next ?? null} move={turn} />
            </>
          )}
        </Loaded>
      )}
    </Stack>
  )
}

export function ProfilePage({
  source,
  view,
  open,
  page,
  access,
  write,
  older,
  focus,
  refresh,
}: Props & {
  page: PostPage | null
  access?: Access | null
  write?: (post: Post | 'new') => void
  older: boolean
  focus: () => void
  refresh: () => void
}) {
  const account = useAccount()
  const peer = source.kind === 'peer'
  const own = source.viewer === view?.author
  if (!page)
    return (
      <p role="status" className="text-sm text-on-surface-variant">
        {peer && !own
          ? 'Posts are unavailable. Check that you and this contact are connected.'
          : view?.id
            ? 'This post is unavailable.'
            : 'These posts are unavailable.'}
      </p>
    )

  const profile = view && !view.id ? view : null
  const follow =
    source.viewer &&
    !own &&
    page.following !== undefined &&
    (peer || (access && (page.following || (access.profile_posts && access.post_follows))))
  // Only the existing anonymous RSS probe can make the public link visible.
  const rss = !peer && (!source.viewer || (access?.profile_posts && access.post_rss))
  return (
    <>
      {profile && (
        <Row gap="xs" wrap>
          {own && write && (
            <Button icon={PenLine} variant="filled" place="max-w-full" onClick={() => write('new')}>
              New post
            </Button>
          )}
          {follow && (
            <Follow
              source={source}
              author={profile.author}
              following={!!page.following}
              visible={peer ? undefined : () => socialAccess(account).get() === access}
              changed={focus}
            />
          )}
          {!peer && <ProfileLinks author={profile.author} rss={!!rss} />}
        </Row>
      )}
      {peer && !own && !view?.id && (
        <p className="text-xs text-on-surface-variant">
          P2P posts are available while contacts are connected.
        </p>
      )}
      {!page.items.length && (
        <p role="status" className="text-sm text-on-surface-variant">
          {older || page.next
            ? 'No visible posts on this page.'
            : own
              ? 'You haven’t posted yet.'
              : !source.viewer
                ? 'No public posts to show.'
                : view
                  ? 'No posts to show.'
                  : 'Follow people from their profiles to see their posts here.'}
        </p>
      )}
      {page.items.map(post => (
        <PostCard
          key={post.author + '/' + post.id}
          source={source}
          post={post}
          open={open}
          edit={own ? write : undefined}
          changed={refresh}
        />
      ))}
    </>
  )
}

function ProfileLinks({ author, rss }: { author: string; rss: boolean }) {
  const account = useAccount()
  const shown = useNameLabel(handleName(author))
  const hidden = useStore(s => s.streamer || s.blocked[author] === true)
  const siteRss = useStore(s => {
    const site: typeof s.settings & { post_rss?: boolean } = siteDefaults(s)
    return site.post_rss !== false
  })
  if (hidden || shown !== author) return null
  const copy = account.lifetime.inSession(() => {
    const state = account.store.getState()
    if (state.streamer || state.blocked[author]) return
    void copyText(account.shareOrigin + profilePath(author), 'Profile link copied', account)
  })
  return (
    <>
      <Button icon={Link2} place="max-w-full" onClick={copy}>
        Copy profile link
      </Button>
      {siteRss && rss && <ProfileRss author={author} />}
    </>
  )
}
