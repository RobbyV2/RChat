'use client'

import { useState } from 'react'
import { Ellipsis, VolumeX, Volume2, UserX } from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { mutedAuthors, mutePosts } from '../../lib/profile_posts/mutes'
import { useLive } from '../../lib/place/react'
import { Button, IconButton } from '../controls'
import { useAction } from '../loaded'
import { FieldError } from '../ui'
import type { Post, PostSource } from '../../lib/profile_posts/model'
import { useSocialAccess } from '../../lib/profile_posts/social_access'
import { Row } from '../layout'
import { PostPoll } from './interaction/polls'
import { PostReactions } from './interaction/reactions'
import { PostReplies } from './interaction/replies'
import { PostTags } from './interaction/tags'

interface Props {
  source: PostSource
  post: Post
  changed?: () => void
}

function AuthorOptions({ source, post, changed }: Props) {
  const account = useAccount()
  const [show, open] = useState(false)
  const muted = useLive(mutedAuthors(account)).has(post.author)
  const action = useAction()
  return (
    <>
      <IconButton
        place="ml-auto"
        size="sm"
        icon={Ellipsis}
        label="Author options"
        aria-expanded={show}
        onClick={() => open(!show)}
      />
      {show && (
        <Row gap="xs" place="w-full" justify="end" wrap>
          <Button
            disabled={action.busy}
            icon={muted ? Volume2 : VolumeX}
            onClick={() =>
              void action.run(async () => {
                await mutePosts(account, post.author, !muted, source.server)
                open(false)
                changed?.()
              })
            }
          >
            {muted ? 'Unmute posts' : 'Mute posts'}
          </Button>
          <Button
            disabled={action.busy}
            icon={UserX}
            onClick={() => {
              const state = account.store.getState()
              if (
                !post.user ||
                state.me?.username !== source.viewer ||
                state.guest ||
                state.streamer
              )
                return
              open(false)
              state.askBlock(post.user)
            }}
          >
            Block account
          </Button>
        </Row>
      )}
      <FieldError message={action.error} />
    </>
  )
}

// Render inside the same reveal boundary as the text and media. Never hand
// an embedded post to another account's notification or reaction controls.
export function PostInteractions(props: Props) {
  const { source, post } = props
  const policy = useSocialAccess()
  const allowed = useStore(
    s =>
      !s.streamer &&
      !s.authExpired &&
      !s.signedOut &&
      !s.blocked[post.author] &&
      source.viewer === (s.guest ? null : (s.me?.username ?? null))
  )
  if (
    !allowed ||
    source.kind !== 'hosted' ||
    !post.user ||
    post.user.username !== post.author ||
    (source.viewer ? !policy?.profile_posts : post.audience !== 'public') ||
    (!post.stats && !post.poll)
  )
    return null
  return (
    <>
      <PostTags {...props} />
      <PostPoll {...props} />
      <Row gap="2xs" lineGap="3xs" wrap look="wrap-anywhere empty:hidden">
        <PostReactions {...props} />
        <PostReplies {...props} />
        {source.viewer && post.author !== source.viewer && <AuthorOptions {...props} />}
      </Row>
    </>
  )
}
