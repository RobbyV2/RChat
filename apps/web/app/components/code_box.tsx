'use client'

import { useState, type ReactNode } from 'react'
import { Eye } from 'lucide-react'
import { useStore } from '../lib/store'
import { Button } from './controls'
import { Row, Stack } from './layout'
import { CopyButton, QrCode } from './share_code'
import { fieldCls } from './ui'

// A field that holds a code to copy or paste.
export const codeAreaCls = `${fieldCls} w-full resize-none font-mono text-xs break-all md:text-xs`

const WORDS = {
  contact: {
    qr: 'Your P2P contact code',
    field: 'Your P2P contact code',
    copy: 'Copy contact code',
    data: { 'data-p2p-card': '' },
  },
  invite: {
    qr: 'P2P server invite code',
    field: 'Invite code',
    copy: 'Copy invite code',
    data: { 'data-p2p-code': '' },
  },
} as const

// A P2P code, a contact's or a server invite's, as a QR and a string with what to know about
// sharing it under them. In streamer mode both stay hidden until asked for.
export function CodeBox({
  text,
  what,
  children,
}: {
  text: string
  what: keyof typeof WORDS
  children: ReactNode
}) {
  const streamer = useStore(s => s.streamer)
  const [shown, setShown] = useState(false)
  const words = WORDS[what]
  if (streamer && !shown)
    return (
      <Button onClick={() => setShown(true)}>
        <Eye size={16} />
        Show code
      </Button>
    )
  return (
    <Stack gap="md" align="start">
      <div className="w-64 max-w-full">
        <QrCode text={text} label={words.qr} size="lg" />
      </div>
      <Row gap="2xs" align="start" place="w-full">
        <textarea
          readOnly
          value={text}
          rows={4}
          aria-label={words.field}
          {...words.data}
          onFocus={e => e.currentTarget.select()}
          className={codeAreaCls}
        />
        <CopyButton text={text} label={words.copy} />
      </Row>
      <p className="text-xs text-on-surface-variant">{children}</p>
    </Stack>
  )
}
