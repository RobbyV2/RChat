'use client'

import { useId } from 'react'
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, UserMinus, UserPlus } from 'lucide-react'
import type { PostSource } from '../../lib/profile_posts/model'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { useAction } from '../loaded'
import { FieldError } from '../ui'

export function Follow({
  source,
  author,
  following,
  nameId,
  visible,
  changed,
}: {
  source: PostSource
  author: string
  following: boolean
  nameId?: string
  visible?: (author: string) => boolean
  changed: () => void
}) {
  const action = useAction()
  const label = useId()
  return (
    <Stack gap="xs" align="start" place="max-w-full" look="wrap-anywhere">
      <Button
        variant={following ? 'text' : 'tonal'}
        icon={following ? UserMinus : UserPlus}
        aria-labelledby={nameId ? label + ' ' + nameId : undefined}
        place="max-w-full"
        busy={action.busy ? 'keep-focus' : false}
        onClick={event => {
          const button = event.currentTarget
          void action.run(async () => {
            if (visible && !visible(author)) throw new Error('This profile is unavailable.')
            await source.follow(author, !following)
            // The revision can remove this button before the mutation resolves.
            if (document.activeElement === button || document.activeElement === document.body)
              changed()
          })
        }}
      >
        <span id={label}>{following ? 'Unfollow' : 'Follow'}</span>
      </Button>
      <FieldError message={action.error} />
    </Stack>
  )
}

const pageLabels = {
  'Post pages': ['Newer posts', 'Older posts'],
  'Following pages': ['Newer posts', 'Older posts'],
  'Remote profile pages': ['Newer posts', 'Older posts'],
  'Notification pages': ['Newer notifications', 'Older notifications'],
  'Channel update pages': ['Newer', 'Older'],
  'People pages': ['Previous people', 'More people'],
  'Hashtag pages': ['Previous tags', 'More tags'],
} as const

export function BrowsePages<Cursor>({
  label = 'Post pages',
  cursors,
  next,
  move,
}: {
  label?: keyof typeof pageLabels
  cursors: Cursor[]
  next: Cursor | null
  move: (cursors: Cursor[]) => void
}) {
  if (!cursors.length && next === null) return null
  const [back, more] = pageLabels[label]
  const horizontal = label === 'People pages' || label === 'Hashtag pages'
  return (
    <Row as="nav" aria-label={label} gap="sm" wrap>
      {cursors.length > 0 && (
        <Button
          icon={horizontal ? ArrowLeft : ArrowUp}
          place="max-w-full"
          onClick={() => move(cursors.slice(0, -1))}
        >
          {back}
        </Button>
      )}
      {next !== null && (
        <Button
          icon={horizontal ? ArrowRight : ArrowDown}
          place="ml-auto max-w-full"
          onClick={() => move([...cursors, next])}
        >
          {more}
        </Button>
      )}
    </Row>
  )
}
