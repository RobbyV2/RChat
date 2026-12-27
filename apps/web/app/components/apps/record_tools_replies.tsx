'use client'

import { useId, useState } from 'react'
import { canChangeReply, type RecordReply } from '../../lib/apps/record_tools'
import { useStore } from '../../lib/client/react'
import { limitsOf } from '../../lib/instance_limits'
import { fullTime } from '../../lib/timestamps'
import { Button, TextArea } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Loaded } from '../loaded'
import { FieldError, Masked } from '../ui'
import { Author, RecordError } from './records_fields'
import { useRecordTool, type ToolContext } from './record_tools_shared'

type Change = (work: (signal: AbortSignal) => Promise<void>, done?: () => void) => void

function ReplyForm({
  original,
  busy,
  send,
  cancel,
}: {
  original?: string
  busy: boolean
  send: (text: string, clear: () => void) => void
  cancel?: () => void
}) {
  const [body, setBody] = useState(original ?? '')
  const errorId = useId()
  const max = useStore(s => limitsOf(s.instance).message_chars)
  const tooLong = [...body].length > max
  return (
    <Stack
      gap="sm"
      as="form"
      onSubmit={event => {
        event.preventDefault()
        if (busy || !body.trim() || tooLong || body === original) return
        send(body, () => setBody(''))
      }}
    >
      <TextArea
        label={cancel ? 'Edit your reply' : 'Reply to this record'}
        value={body}
        required
        rows={3}
        wrong={tooLong}
        aria-describedby={tooLong ? errorId : undefined}
        disabled={busy}
        onChange={e => setBody(e.target.value)}
      />
      <FieldError id={errorId} message={tooLong ? `Use at most ${max} characters.` : null} />
      <Row gap="sm" wrap>
        <Button
          type="submit"
          variant="filled"
          size="md"
          busy={busy}
          disabled={!body.trim() || tooLong || body === original}
        >
          {cancel ? 'Save reply' : 'Post reply'}
        </Button>
        {cancel && (
          <Button size="md" onClick={cancel} disabled={busy}>
            Cancel
          </Button>
        )}
      </Row>
    </Stack>
  )
}

export function ReplyItem({
  context,
  reply,
  busy,
  change,
  removed,
}: {
  context: ToolContext
  reply: RecordReply
  busy: boolean
  change: Change
  removed: () => void
}) {
  const [mode, setMode] = useState<'show' | 'edit' | 'delete'>('show')
  const { tools } = context
  const author = context.record.author ? reply.author : ''
  const mine = !!author && canChangeReply(reply, tools.viewer ?? '', tools.writable)
  const close = () => setMode('show')
  return (
    <Surface
      as="li"
      pad="md"
      gap="sm"
      tone="low"
      look="wrap-anywhere"
      onKeyDown={event => {
        if (mode === 'show' || event.key !== 'Escape' || event.nativeEvent.isComposing) return
        event.preventDefault()
        event.stopPropagation()
        if (!busy) close()
      }}
    >
      <Row gap="sm" wrap>
        <Author author={author} />
        <time
          className="text-xs text-on-surface-variant"
          dateTime={new Date(reply.created_at).toISOString()}
        >
          {fullTime(reply.created_at)}
        </time>
        {reply.version > 1 && <span className="text-xs text-on-surface-variant">Edited</span>}
      </Row>
      {mine && mode === 'edit' ? (
        <ReplyForm
          original={reply.body}
          busy={busy}
          send={text => change(signal => tools.edit(reply, text, signal), close)}
          cancel={close}
        />
      ) : (
        <Covered what="preview" as="p" look="whitespace-pre-wrap">
          <Masked text={reply.body} by={author || null} />
        </Covered>
      )}
      {mine && mode === 'show' && (
        <Row gap="sm" wrap>
          <Button size="md" disabled={busy} onClick={() => setMode('edit')}>
            Edit reply
          </Button>
          <Button size="md" disabled={busy} variant="danger" onClick={() => setMode('delete')}>
            Delete reply
          </Button>
        </Row>
      )}
      {mine && mode === 'delete' && (
        <Stack gap="xs">
          <p>Delete this reply for everyone who can read the record?</p>
          <Row gap="sm" wrap>
            <Button
              size="md"
              variant="filled-danger"
              busy={busy}
              onClick={() => change(signal => tools.remove(reply, signal), removed)}
            >
              Confirm delete
            </Button>
            <Button size="md" disabled={busy} onClick={close}>
              Cancel
            </Button>
          </Row>
        </Stack>
      )}
    </Surface>
  )
}

export function RecordReplies({ context }: { context: ToolContext }) {
  const { app, tools } = context
  const [pages, setPages] = useState<string[]>([])
  const cursor = pages.at(-1)
  const { load, refresh, busy, change, error, clear } = useRecordTool(
    context,
    signal => tools.replies(cursor, signal),
    [cursor]
  )
  const first = () => {
    clear()
    if (cursor) setPages([])
    else refresh()
  }
  const back = () => {
    clear()
    setPages(pages.slice(0, -1))
  }
  return (
    <Stack gap="sm">
      <Row gap="sm" justify="between" wrap>
        <strong>Replies</strong>
        <Button size="md" onClick={first} disabled={busy}>
          {cursor ? 'Newest replies' : 'Refresh replies'}
        </Button>
      </Row>
      <RecordError error={error} app={app} />
      <Loaded load={load} what="replies">
        {page => (
          <Stack gap="sm">
            {!tools.writable && (
              <p className="text-sm text-on-surface-variant">Replies are read-only for you.</p>
            )}
            {!context.record.author && (
              <p className="text-sm text-on-surface-variant">
                Reply authors are hidden in your view.
              </p>
            )}
            {tools.writable && !cursor && (
              <ReplyForm
                busy={busy}
                send={(body, clear) => change(signal => tools.post(body, signal), clear)}
              />
            )}
            {!page.replies.length && <p>{cursor ? 'No older replies.' : 'No replies yet.'}</p>}
            <Stack as="ol" aria-label="Replies, newest first" gap="sm">
              {page.replies.map(reply => (
                <ReplyItem
                  key={JSON.stringify([reply.id, reply.version, reply.author])}
                  context={context}
                  reply={reply}
                  busy={busy}
                  change={change}
                  removed={() => {
                    if (cursor && page.replies.length === 1) back()
                  }}
                />
              ))}
            </Stack>
            <Row gap="sm" wrap>
              {cursor && (
                <Button size="md" disabled={busy} onClick={back}>
                  Newer replies
                </Button>
              )}
              {page.more && page.cursor && page.cursor !== cursor && (
                <Button
                  size="md"
                  disabled={busy}
                  onClick={() => {
                    clear()
                    if (page.cursor) setPages([...pages, page.cursor])
                  }}
                >
                  Older replies
                </Button>
              )}
            </Row>
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}
