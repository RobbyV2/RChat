'use client'

import { useId } from 'react'
import { ArrowLeft, ArrowRight, UserMinus, UserPlus } from 'lucide-react'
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

export function BrowsePages({
  people = false,
  cursors,
  next,
  move,
}: {
  people?: boolean
  cursors: string[]
  next: string | null
  move: (cursors: string[]) => void
}) {
  if (!cursors.length && !next) return null
  return (
    <Row as="nav" aria-label={people ? 'People pages' : 'Post pages'} gap="sm" wrap>
      {cursors.length > 0 && (
        <Button icon={ArrowLeft} place="max-w-full" onClick={() => move(cursors.slice(0, -1))}>
          {people ? 'Previous people' : 'Newer posts'}
        </Button>
      )}
      {next && (
        <Button place="ml-auto max-w-full" onClick={() => move([...cursors, next])}>
          {people ? 'More people' : 'Older posts'}
          <ArrowRight size={16} aria-hidden className="shrink-0" />
        </Button>
      )}
    </Row>
  )
}
