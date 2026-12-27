'use client'

import { useDeferredValue, useMemo, useState } from 'react'
import { plural } from '../lib/bytes'
import { meshBudget, TOO_LONG, type MeshReply, type MeshRules } from '../lib/mesh'
import { Select, TextArea } from './controls'
import { Stack } from './layout'

export function MeshBudget({
  rules,
  text,
  reply,
}: {
  rules: MeshRules
  text: string
  reply: MeshReply
}) {
  const { left } = useMemo(() => meshBudget(rules, text, reply), [rules, text, reply])
  const over = left === undefined || left < 0
  return (
    <p role="status" className={over ? 'text-sm text-error' : 'text-sm text-on-surface-variant'}>
      {left !== undefined &&
        (left < 0 ? plural(-left, 'byte') + ' over. ' : plural(left, 'byte') + ' left')}
      {over && (!text.trim() ? 'Enter a message.' : TOO_LONG)}
    </p>
  )
}

// A local preview. It never writes a draft, allocates a counter or queues a message.
export function MeshPreview({ rules }: { rules: MeshRules }) {
  const [text, setText] = useState('')
  const draft = useDeferredValue(text)
  const [reply, setReply] = useState<MeshReply>(null)
  return (
    <Stack gap="sm">
      <TextArea
        label="Check a message length"
        placeholder="Type a short text here. Nothing will be sent."
        rows={2}
        value={text}
        onChange={e => setText(e.target.value)}
      />
      <Select
        label="Reply to"
        value={reply ?? ''}
        onChange={e => {
          const value = e.target.value
          setReply(value === 'mesh' || value === 'event' ? value : null)
        }}
      >
        <option value="">No reply</option>
        <option value="mesh">Mesh message</option>
        <option value="event">P2P room event</option>
      </Select>
      <MeshBudget rules={rules} text={draft} reply={reply} />
    </Stack>
  )
}
