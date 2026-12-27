'use client'

import { useEffect, useId, useRef, useState, type ReactNode } from 'react'
import {
  ArrowDown,
  ArrowUp,
  ChevronLeft,
  ChevronRight,
  CornerLeftUp,
  CornerRightDown,
  GitBranch,
  List,
} from 'lucide-react'
import type { ConversationView, LetterNode } from '../../lib/letters/types'
import { Chip, IconButton, LinkButton } from '../controls'
import { Inset, Row, Stack } from '../layout'
import { Masked } from '../ui'

export function LetterTimeline({
  conversation,
  children,
  snooze,
  shortcut,
}: {
  conversation: ConversationView
  children: (node: LetterNode, replyTo: LetterNode | undefined) => ReactNode
  snooze?: () => void
  shortcut?: (node: LetterNode, key: 'r' | 'a' | 'f') => (() => void) | undefined
}) {
  const title = useRef<HTMLHeadingElement>(null)
  const prefix = useId()
  const articles = useRef(new Map<string, HTMLElement>())
  const [back, setBack] = useState<string | null>(null)
  useEffect(() => {
    title.current?.focus()
  }, [conversation.cid])

  // Keep every message visible on first open. A branch follows the path to
  // one leaf, including ancestors it shares with other replies.
  const { branches, nodes } = conversation
  const [leaf, setLeaf] = useState<string | null>(null)
  const count = branches.length
  const visible = nodes.filter(n => !n.hidden)
  const byId = new Map(visible.map(node => [node.id, node]))
  const selected = leaf === null ? -1 : branches.findIndex(path => path.at(-1) === leaf)
  const branch = selected === -1 ? count - 1 : selected
  const timeline = selected === -1 || count < 2
  const showBranch = (index: number | null) => {
    setBack(null)
    setLeaf(index === null ? null : (branches[(index + count) % count]?.at(-1) ?? null))
  }
  const rows = timeline ? visible : branches[branch].flatMap(id => byId.get(id) ?? [])
  const positions = new Map(rows.map((node, index) => [node.id, index]))
  const latest = rows.at(-1)
  const returning = back === null ? undefined : byId.get(back)
  // Keep message IDs out of the URL and DOM. Only rows in the current reader
  // can be targeted, even with a second copy of the same letter on screen.
  const rowId = (index: number) => prefix + '-message-' + index
  const jump = (id: string, from: LetterNode | null = null) => {
    const row = articles.current.get(id)
    if (!row) return
    setBack(from?.id ?? null)
    row.focus({ preventScroll: true })
    row.scrollIntoView({ block: 'start', inline: 'nearest' })
  }

  return (
    <Stack
      as="section"
      aria-labelledby={prefix}
      gap="none"
      place="mx-auto w-full max-w-3xl shrink-0"
      onKeyDown={e => {
        const target = e.target
        if (
          e.nativeEvent.isComposing ||
          e.defaultPrevented ||
          e.ctrlKey ||
          e.metaKey ||
          e.altKey ||
          e.shiftKey ||
          !(target instanceof HTMLElement) ||
          !e.currentTarget.contains(target) ||
          target.closest('input,textarea,select,[contenteditable],[role="textbox"]')
        )
          return
        const key = e.key
        if (key === 's' && snooze) {
          if (!e.repeat) snooze()
        } else if (key === 'r' || key === 'a' || key === 'f') {
          // From the subject, act on the latest message in this view. Inside
          // an article, never fall back to another message if it can't reply.
          const index = target.closest('[data-letter-index]')?.getAttribute('data-letter-index')
          const node = index == null ? latest : rows[Number(index)]
          const action = node && shortcut?.(node, key)
          if (!action) return
          if (!e.repeat) action()
        } else if (count > 1 && (key === 't' || key === '[' || key === ']')) {
          if (key === 't') showBranch(timeline ? branch : null)
          else showBranch(branch + (key === ']' ? 1 : -1))
          title.current?.focus()
        } else return
        e.preventDefault()
        e.stopPropagation()
      }}
    >
      <Inset as="header" pad="sm" gap="xs">
        <h2
          id={prefix}
          ref={title}
          tabIndex={-1}
          dir="auto"
          className="text-xl leading-snug font-semibold wrap-anywhere focus-visible:outline-2 focus-visible:outline-primary"
        >
          <Masked text={conversation.subject.trim() ? conversation.subject : '(No subject)'} />
        </h2>
        {rows.length > 1 && latest && (
          <Row gap="xs" wrap justify="between" text="sm" ink="muted">
            <span>{rows.length} messages</span>
            <LinkButton aria-controls={rowId(rows.length - 1)} onClick={() => jump(latest.id)}>
              <ArrowDown size={16} aria-hidden />
              Latest message
            </LinkButton>
          </Row>
        )}
        {count > 1 && (
          <Row gap="xs" wrap justify="between">
            <Row gap="xs" role="group" aria-label="Letter view" wrap>
              <Chip
                icon={List}
                on={timeline}
                onClick={() => showBranch(null)}
                aria-keyshortcuts="T"
              >
                Timeline
              </Chip>
              <Chip icon={GitBranch} on={!timeline} onClick={() => showBranch(branch)}>
                By branch
              </Chip>
            </Row>
            {timeline ? (
              <span className="text-sm text-on-surface-variant">{count} branches</span>
            ) : (
              <Row gap="2xs" wrap>
                <IconButton
                  icon={ChevronLeft}
                  label="Previous branch"
                  aria-keyshortcuts="["
                  onClick={() => showBranch(branch - 1)}
                />
                <span aria-live="polite" className="text-sm">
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
      </Inset>
      {!rows.length && (
        <p role="status" className="text-sm text-on-surface-variant">
          No messages to show.
        </p>
      )}
      {rows.map((node, index) => {
        const parentIndex =
          node.parent && node.parent !== rows[index - 1]?.id && node.parent !== node.id
            ? positions.get(node.parent)
            : undefined
        const backIndex = returning?.parent === node.id ? positions.get(returning.id) : undefined
        const branched = count > 1 && timeline
        return (
          <Inset
            as="article"
            key={node.id}
            id={rowId(index)}
            ref={element => {
              if (element) articles.current.set(node.id, element)
              else articles.current.delete(node.id)
            }}
            data-letter-index={index}
            tabIndex={-1}
            aria-label={`Message ${index + 1} of ${rows.length}`}
            border="top"
            pad="sm"
            gap="md"
            look="focus-visible:-outline-offset-2 focus-visible:outline-2 focus-visible:outline-primary"
          >
            {(branched || parentIndex !== undefined || backIndex !== undefined) && (
              <Row gap="sm" wrap text="sm" ink="muted">
                {branched && (
                  <Row as="span" gap="2xs">
                    <GitBranch size={14} aria-hidden />
                    Branch {node.branch + 1}
                  </Row>
                )}
                {parentIndex !== undefined && (
                  <LinkButton
                    aria-controls={rowId(parentIndex)}
                    onClick={() => jump(rows[parentIndex].id, node)}
                  >
                    <CornerLeftUp size={16} aria-hidden />
                    Go to parent message {parentIndex + 1}
                  </LinkButton>
                )}
                {backIndex !== undefined && (
                  <LinkButton
                    aria-controls={rowId(backIndex)}
                    onClick={() => jump(rows[backIndex].id)}
                  >
                    <CornerRightDown size={16} aria-hidden />
                    Back to reply {backIndex + 1}
                  </LinkButton>
                )}
              </Row>
            )}
            {children(node, parentIndex === undefined ? undefined : rows[parentIndex])}
          </Inset>
        )
      })}
      {rows.length > 1 && (
        <Inset pad="sm" align="start">
          <LinkButton aria-controls={prefix} onClick={() => title.current?.focus()}>
            <ArrowUp size={16} aria-hidden />
            Back to subject
          </LinkButton>
        </Inset>
      )}
    </Stack>
  )
}
