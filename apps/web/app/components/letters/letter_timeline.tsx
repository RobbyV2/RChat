'use client'

import { useEffect, useRef, useState, type ReactNode } from 'react'
import { ChevronLeft, ChevronRight, GitBranch, List } from 'lucide-react'
import type { ConversationView, LetterNode } from '../../lib/letters/types'
import { Chip, IconButton } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Masked } from '../ui'

const stripes = [
  'border-s-4 border-primary',
  'border-s-4 border-tertiary',
  'border-s-4 border-secondary',
] as const

export function LetterTimeline({
  conversation,
  children,
}: {
  conversation: ConversationView
  children: (node: LetterNode, replyTo: LetterNode | undefined) => ReactNode
}) {
  const title = useRef<HTMLHeadingElement>(null)
  useEffect(() => {
    title.current?.focus()
  }, [conversation.cid])

  // Keep every message visible on first open. A branch follows the path to
  // one leaf, including ancestors it shares with other replies.
  const { branches, nodes } = conversation
  const [leaf, setLeaf] = useState<string | null>(null)
  const count = branches.length
  const byId = new Map(nodes.map(node => [node.id, node]))
  const selected = leaf === null ? -1 : branches.findIndex(path => path.at(-1) === leaf)
  const branch = selected === -1 ? count - 1 : selected
  const timeline = selected === -1 || count < 2
  const showBranch = (index: number) => setLeaf(branches[(index + count) % count]?.at(-1) ?? null)
  const rows = timeline ? nodes : branches[branch].flatMap(id => byId.get(id) ?? [])

  return (
    <Stack
      gap="sm"
      place="min-w-0"
      onKeyDown={e => {
        if (
          count < 2 ||
          e.nativeEvent.isComposing ||
          e.defaultPrevented ||
          e.ctrlKey ||
          e.metaKey ||
          e.altKey ||
          e.shiftKey
        )
          return
        if (e.key === 't') {
          if (timeline) showBranch(branch)
          else setLeaf(null)
        } else if (e.key === '[' || e.key === ']') {
          showBranch(branch + (e.key === ']' ? 1 : -1))
        } else return
        e.preventDefault()
        e.stopPropagation()
        title.current?.focus()
      }}
    >
      <h2 ref={title} tabIndex={-1} className="text-lg font-semibold wrap-anywhere">
        <Masked text={conversation.subject || '(No subject)'} />
      </h2>
      {count > 1 && (
        <Row gap="xs" wrap justify="between">
          <Row gap="xs" role="group" aria-label="Letter view" wrap>
            <Chip icon={List} on={timeline} onClick={() => setLeaf(null)} aria-keyshortcuts="T">
              Timeline
            </Chip>
            <Chip icon={GitBranch} on={!timeline} onClick={() => showBranch(branch)}>
              By branch
            </Chip>
          </Row>
          {timeline ? (
            <span className="text-xs text-on-surface-variant">{count} branches</span>
          ) : (
            <Row gap="2xs">
              <IconButton
                icon={ChevronLeft}
                label="Previous branch"
                aria-keyshortcuts="["
                onClick={() => showBranch(branch - 1)}
              />
              <span aria-live="polite" className="text-xs">
                Branch {branch + 1} of {count}
              </span>
              <IconButton
                icon={ChevronRight}
                label="Next branch"
                aria-keyshortcuts="]"
                onClick={() => showBranch(branch + 1)}
              />
            </Row>
          )}
        </Row>
      )}
      {!rows.length && <p className="text-sm text-on-surface-variant">No messages to show.</p>}
      {rows.map((node, index) => {
        const parent =
          node.parent && node.parent !== rows[index - 1]?.id ? byId.get(node.parent) : undefined
        const striped = count > 1 && timeline
        return (
          <Surface
            key={node.id}
            as="article"
            tone="base"
            radius="lg"
            pad="md"
            gap="md"
            look={striped ? stripes[node.branch % stripes.length] : undefined}
          >
            {striped && (
              <span className="text-xs font-medium text-on-surface-variant">
                Branch {node.branch + 1}
              </span>
            )}
            {children(node, parent)}
          </Surface>
        )
      })}
    </Stack>
  )
}
