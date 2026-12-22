'use client'

import { Reply } from 'lucide-react'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Name } from '../name'
import { personCalled } from '../../lib/names'
import type { ConversationView } from '../../lib/letters/types'

export function LetterView({
  conversation,
  onReply,
}: {
  conversation: ConversationView
  onReply: (id: string) => void
}) {
  return (
    <Stack gap="sm">
      <Surface tone="high" radius="lg" pad="lg">
        <span className="text-lg font-medium">{conversation.subject || '(No subject)'}</span>
      </Surface>
      {conversation.nodes.map(node => (
        <Surface key={node.id} tone="plain" radius="lg" pad="lg" gap="sm">
          <Row gap="sm" justify="between">
            <Name of={personCalled(node.author)} />
            <span className="text-xs text-on-surface-variant">
              {node.via === 'chain' ? 'Earlier message' : node.via === 'bcc' ? 'BCC' : ''}
            </span>
          </Row>
          <span className="text-sm text-on-surface-variant">
            To{' '}
            {node.to.length
              ? node.to.map((person, index) => (
                  <span key={person}>
                    {index > 0 ? ', ' : ''}
                    <Name of={personCalled(person)} />
                  </span>
                ))
              : 'nobody'}
          </span>
          {node.cc.length > 0 && (
            <span className="text-sm text-on-surface-variant">
              CC{' '}
              {node.cc.map((person, index) => (
                <span key={person}>
                  {index > 0 ? ', ' : ''}
                  <Name of={personCalled(person)} />
                </span>
              ))}
            </span>
          )}
          {node.bcc && node.bcc.length > 0 && (
            <span className="text-sm text-on-surface-variant">
              BCC{' '}
              {node.bcc.map((person, index) => (
                <span key={person}>
                  {index > 0 ? ', ' : ''}
                  <Name of={personCalled(person)} />
                </span>
              ))}
            </span>
          )}
          <p className="whitespace-pre-wrap">{node.body}</p>
          {node.added.length > 0 && (
            <span className="text-xs text-primary">
              Added{' '}
              {node.added.map((person, index) => (
                <span key={person}>
                  {index > 0 ? ' , ' : ''}
                  <Name of={personCalled(person)} />
                </span>
              ))}
            </span>
          )}
          {node.dropped.length > 0 && (
            <span className="text-xs text-on-surface-variant">
              Removed{' '}
              {node.dropped.map((person, index) => (
                <span key={person}>
                  {index > 0 ? ' , ' : ''}
                  <Name of={personCalled(person)} />
                </span>
              ))}
            </span>
          )}
          <Row gap="sm" justify="end">
            <Button icon={Reply} onClick={() => onReply(node.id)}>
              Reply
            </Button>
          </Row>
        </Surface>
      ))}
    </Stack>
  )
}
