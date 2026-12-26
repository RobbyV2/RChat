'use client'

import { Reply, ReplyAll } from 'lucide-react'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { LetterTimeline } from './letter_timeline'
import { Name } from '../name'
import { MessageTime } from '../timestamp'
import { Masked } from '../ui'
import { personCalled } from '../../lib/names'
import { STAMP_MAX } from '../../lib/timestamps'
import type { ConversationView } from '../../lib/letters/types'
import type { ReplyMode } from '../../lib/letters/compose'

function People({ label, names }: { label: string; names: string[] }) {
  if (!names.length) return null
  return (
    <span className="text-xs wrap-anywhere text-on-surface-variant">
      {label}{' '}
      {names.map((person, index) => (
        <span key={person}>
          {index > 0 && ', '}
          <Name of={personCalled(person)} />
        </span>
      ))}
    </span>
  )
}

export function LetterView({
  conversation,
  onReply,
}: {
  conversation: ConversationView
  onReply?: (id: string, mode: ReplyMode) => void
}) {
  return (
    <LetterTimeline key={conversation.cid} conversation={conversation}>
      {(node, parent) => {
        const canReplyAll =
          node.via !== 'bcc' &&
          (node.cc.length > 0 || (node.via !== 'author' && node.to.length > 1))
        return (
          <>
            <Stack gap="2xs">
              <Row gap="xs" justify="between" wrap>
                <Name of={personCalled(node.author)} look="text-sm font-semibold wrap-anywhere" />
                {Math.abs(node.at) <= STAMP_MAX && (
                  <MessageTime ts={node.at} className="text-xs text-on-surface-variant" />
                )}
              </Row>
              {parent && (
                <span className="text-xs text-on-surface-variant">
                  In reply to <Name of={personCalled(parent.author)} />
                </span>
              )}
              <People label="To" names={node.to} />
              <People label="Cc" names={node.cc} />
              {node.via === 'bcc' ? (
                <span className="text-xs font-medium text-primary">Bcc to you</span>
              ) : node.bcc ? (
                <People label="Bcc" names={node.bcc} />
              ) : null}
              {node.via === 'chain' && (
                <span className="text-xs text-on-surface-variant">Shared earlier message</span>
              )}
              <People label="Added" names={node.added} />
              <People label="Removed" names={node.dropped} />
            </Stack>
            <p className="text-sm leading-relaxed wrap-anywhere whitespace-pre-wrap">
              <Masked text={node.body} by={node.author} />
            </p>
            {onReply && !node.request && !conversation.youLeft && (
              <Row gap="xs" wrap>
                <Button variant="tonal" icon={Reply} onClick={() => onReply(node.id, 'reply')}>
                  Reply
                </Button>
                {canReplyAll && (
                  <Button icon={ReplyAll} onClick={() => onReply(node.id, 'all')}>
                    Reply all
                  </Button>
                )}
              </Row>
            )}
          </>
        )
      }}
    </LetterTimeline>
  )
}
