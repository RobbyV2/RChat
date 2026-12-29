'use client'

import { Bookmark, Heart, Repeat2 } from 'lucide-react'
import { useStore } from '../../../lib/client/react'
import { ICON_SIZE } from '../../../lib/controls'
import { labelWith } from '../../../lib/label'
import { personName } from '../../../lib/names'
import { shownUser } from '../../../lib/people'
import type { Post, PostSource } from '../../../lib/profile_posts/model'
import type { ReactionKind } from '../../../lib/profile_posts/reactions'
import { useSocialAccess } from '../../../lib/profile_posts/social_access'
import { Chip, IconButton } from '../../controls'
import { Row } from '../../layout'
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
    <Row gap="xs" wrap text="xs" ink="muted" place="w-full" look="wrap-anywhere">
      <Row as="span" gap="2xs">
        <Repeat2 size={14} aria-hidden className="shrink-0" />
        Boosted by
      </Row>
      <Name
        of={personName(shownUser(actor, null), actor.username === source.viewer)}
        withUsername
        fit="line"
        place="min-w-0 max-w-full"
      />
      {post.boostedAt !== undefined && <MessageTime ts={post.boostedAt / 1000} />}
    </Row>
  )

  if (!favourite && !boost && !bookmark && !stats.favourites && !stats.boosts)
    return attribution || null
  return (
    <>
      {attribution}
      {favourite ? (
        <Chip
          variant="reaction"
          label={labelWith`Favourite · ${stats.favourites}`}
          title={stats.favourited ? 'Remove favourite' : 'Favourite'}
          on={stats.favourited}
          aria-disabled={action.busy}
          onClick={() => toggle('favourite', stats.favourited)}
        >
          <Heart size={ICON_SIZE.sm} className="shrink-0" aria-hidden />
          <span aria-hidden>{stats.favourites}</span>
        </Chip>
      ) : (
        stats.favourites > 0 && (
          <span className="text-xs text-on-surface-variant tabular-nums">
            {stats.favourites} {stats.favourites === 1 ? 'favourite' : 'favourites'}
          </span>
        )
      )}
      {boost ? (
        <Chip
          variant="reaction"
          label={labelWith`Boost publicly · ${stats.boosts}`}
          title={stats.boosted ? 'Undo boost' : 'Boost publicly'}
          on={stats.boosted}
          aria-disabled={action.busy}
          onClick={() => toggle('boost', stats.boosted)}
        >
          <Repeat2 size={ICON_SIZE.sm} className="shrink-0" aria-hidden />
          <span aria-hidden>{stats.boosts}</span>
        </Chip>
      ) : (
        stats.boosts > 0 && (
          <span className="text-xs text-on-surface-variant tabular-nums">
            {stats.boosts} {stats.boosts === 1 ? 'boost' : 'boosts'}
          </span>
        )
      )}
      {bookmark && (
        <IconButton
          icon={Bookmark}
          size="sm"
          label="Bookmark privately"
          tooltip={stats.bookmarked ? 'Remove bookmark' : 'Bookmark privately'}
          pressed={stats.bookmarked}
          aria-disabled={action.busy}
          onClick={() => toggle('bookmark', stats.bookmarked)}
        />
      )}
      <FieldError message={action.error} />
    </>
  )
}
