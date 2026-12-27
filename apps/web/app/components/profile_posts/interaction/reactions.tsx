'use client'

import { Bookmark, Repeat2, Star } from 'lucide-react'
import { useStore } from '../../../lib/client/react'
import { labelWith } from '../../../lib/label'
import { personName } from '../../../lib/names'
import { shownUser } from '../../../lib/people'
import type { Post, PostSource } from '../../../lib/profile_posts/model'
import type { ReactionKind } from '../../../lib/profile_posts/reactions'
import { useSocialAccess } from '../../../lib/profile_posts/social_access'
import { IconButton } from '../../controls'
import { Row, Stack } from '../../layout'
import { useAction } from '../../loaded'
import { Name } from '../../name'
import { MessageTime } from '../../timestamp'
import { FieldError } from '../../ui'

export function PostReactions({
  post,
  source,
  changed,
}: {
  post: Post
  source: PostSource
  changed?: () => void
}) {
  const access = useSocialAccess()
  const actor = post.boostedBy
  const blocked = useStore(s => actor && s.blocked[actor.username])
  const action = useAction()
  const { stats } = post
  if (source.kind !== 'hosted' || !stats) return null

  const react = source.viewer && access?.profile_posts ? source.react : undefined
  const favourite = react && (access?.post_favorites || stats.favourited)
  const boost =
    react &&
    (stats.boosted ||
      (post.audience === 'public' &&
        access?.post_boosts &&
        access.public_posts &&
        access.guest_posts))
  const bookmark = react && (access?.post_bookmarks || stats.bookmarked)
  const toggle = (kind: ReactionKind, selected: boolean) => {
    if (!react) return
    void action.run(async () => {
      await react(post, kind, !selected)
      changed?.()
    })
  }
  const attribution = actor && !blocked && post.audience === 'public' && (
    <Row gap="xs" wrap text="xs" ink="muted">
      <Repeat2 size={14} aria-hidden />
      Boosted by
      <Name
        of={personName(shownUser(actor, null), actor.username === source.viewer)}
        withUsername
        fit="line"
      />
      {post.boostedAt !== undefined && <MessageTime ts={post.boostedAt / 1000} />}
    </Row>
  )

  if (!favourite && !boost && !bookmark && !stats.favourites && !stats.boosts)
    return attribution || null
  return (
    <Stack gap="xs">
      {attribution}
      <Row gap="md" wrap text="xs" ink="muted" look="tabular-nums">
        {favourite ? (
          <Row gap="2xs">
            <IconButton
              icon={Star}
              label={labelWith`Favourite · ${stats.favourites}`}
              tooltip={stats.favourited ? 'Remove favourite' : 'Favourite'}
              pressed={stats.favourited}
              aria-disabled={action.busy}
              onClick={() => toggle('favourite', stats.favourited)}
            />
            <span aria-hidden>{stats.favourites}</span>
          </Row>
        ) : (
          stats.favourites > 0 && (
            <span>
              {stats.favourites} {stats.favourites === 1 ? 'favourite' : 'favourites'}
            </span>
          )
        )}
        {boost ? (
          <Row gap="2xs">
            <IconButton
              icon={Repeat2}
              label={labelWith`Boost publicly · ${stats.boosts}`}
              tooltip={stats.boosted ? 'Undo boost' : 'Boost publicly'}
              pressed={stats.boosted}
              aria-disabled={action.busy}
              onClick={() => toggle('boost', stats.boosted)}
            />
            <span aria-hidden>{stats.boosts}</span>
          </Row>
        ) : (
          stats.boosts > 0 && (
            <span>
              {stats.boosts} {stats.boosts === 1 ? 'boost' : 'boosts'}
            </span>
          )
        )}
        {bookmark && (
          <IconButton
            icon={Bookmark}
            label="Bookmark privately"
            tooltip={stats.bookmarked ? 'Remove bookmark' : 'Bookmark privately'}
            pressed={stats.bookmarked}
            aria-disabled={action.busy}
            onClick={() => toggle('bookmark', stats.bookmarked)}
          />
        )}
      </Row>
      <FieldError message={action.error} />
    </Stack>
  )
}
