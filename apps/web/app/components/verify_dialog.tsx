'use client'
import { useState, type ReactNode } from 'react'
import { Eye } from 'lucide-react'
import { Covered } from './covered'
import { Button, Tab, TextField } from './controls'
import { Grid, Row, Stack, Surface } from './layout'
import { QrScan } from './p2p/qr_scan'
import { QrCode } from './share_code'
import { SAS_EMOJI } from '../lib/e2ee/sas_emoji'
import type { SasState } from '../lib/e2ee/sas'
import { Dialog, FieldError } from './ui'

export type VerifyMode = 'number' | 'show' | 'scan' | 'emoji'

const LABEL: Record<VerifyMode, string> = {
  number: 'Safety number',
  show: 'Show my code',
  scan: 'Scan their code',
  emoji: 'Compare emoji',
}

export interface VerifyResult {
  ok: boolean
  text: string
}

// The ways two people verify each other, for P2P contacts and accounts alike: comparing the
// safety number, one scanning the other's code, and, where both are online, comparing emoji.
export function VerifyPanels({
  modes,
  mode,
  onMode,
  groups,
  keyLine,
  numberNote,
  showNote,
  code,
  pastePlaceholder,
  onScan,
  emoji,
  hidden,
  result,
}: {
  modes: readonly VerifyMode[]
  mode: VerifyMode
  onMode: (m: VerifyMode) => void
  groups: readonly string[]
  keyLine?: ReactNode
  numberNote: ReactNode
  showNote: ReactNode
  code: string | null
  pastePlaceholder: string
  onScan: (text: string) => void
  emoji?: ReactNode
  // Streamer mode keeps numbers and codes covered until shown.
  hidden: boolean
  result: VerifyResult | null
}) {
  const [shown, setShown] = useState(false)
  const [paste, setPaste] = useState('')
  const covered = hidden && !shown && (mode === 'number' || mode === 'show')
  return (
    <>
      <Row role="tablist" aria-label="Verification method" gap="2xs" align="stretch" wrap>
        {modes.map(key => (
          <Tab key={key} selected={mode === key} onClick={() => onMode(key)}>
            {LABEL[key]}
          </Tab>
        ))}
      </Row>
      {covered ? (
        <Button onClick={() => setShown(true)} place="w-fit">
          <Eye size={16} />
          Show code
        </Button>
      ) : mode === 'number' ? (
        <Stack gap="sm">
          <p className="text-sm text-on-surface-variant">{numberNote}</p>
          <Covered
            what="secret"
            as="div"
            data-safety-number
            look="font-mono text-base tracking-wider"
          >
            <Surface pad="sm" tone="base" radius="lg" look="@container">
              <Grid cols={2} gap="2xs" look="@3xs:grid-cols-4 text-center">
                {groups.map((g, i) => (
                  <span key={i}>{g}</span>
                ))}
              </Grid>
            </Surface>
          </Covered>
          {keyLine && (
            <Covered what="secret" as="p" look="font-mono text-2xs text-on-surface-variant">
              {keyLine}
            </Covered>
          )}
        </Stack>
      ) : mode === 'show' ? (
        <Stack gap="sm">
          <p className="text-sm text-on-surface-variant">{showNote}</p>
          {code && <QrCode text={code} label="Your verification code" size="lg" />}
        </Stack>
      ) : mode === 'scan' ? (
        <Stack gap="sm">
          <QrScan label="Camera view for a verification code" onCode={onScan} />
          <p className="text-xs text-on-surface-variant">
            Paste a code only if it reached you in person or over a channel you trust.
          </p>
          <Row gap="sm" align="stretch">
            <TextField
              mono
              textSize="xs"
              value={paste}
              onChange={e => setPaste(e.target.value)}
              placeholder={pastePlaceholder}
              label="Verification code"
              labelShown={false}
            />
            <Button onClick={() => onScan(paste)} disabled={!paste.trim()}>
              Check
            </Button>
          </Row>
        </Stack>
      ) : (
        emoji
      )}
      {result &&
        (result.ok ? (
          <p role="status" className="text-sm text-status-green">
            {result.text}
          </p>
        ) : (
          <FieldError message={result.text} />
        ))}
    </>
  )
}

const FAILED: Record<string, string> = {
  timeout: 'The check timed out. Nothing was marked.',
  mismatch: "The emoji didn't match. Nothing was marked.",
}

export interface EmojiView {
  state: SasState
  emoji: number[] | null
  reason: string | null
}

// Comparing seven emoji with someone who is online: start or accept, compare, confirm.
export function EmojiPanel({
  name,
  view,
  onStart,
  onAccept,
  onConfirm,
  onCancel,
  onRetry,
}: {
  name: ReactNode
  view: EmojiView | null
  onStart: () => void
  onAccept: () => void
  onConfirm: () => void
  onCancel: () => void
  onRetry: () => void
}) {
  const mine = view
  if (!mine)
    return (
      <Stack gap="sm">
        <p className="text-sm text-on-surface-variant">
          Compare seven emoji with {name}. You both need to be online.
        </p>
        <Button variant="filled" size="md" place="w-fit" onClick={onStart}>
          Start
        </Button>
      </Stack>
    )
  switch (mine.state) {
    case 'incoming':
      return (
        <Stack gap="sm">
          <p className="text-sm text-on-surface-variant">{name} wants to compare emoji.</p>
          <Row gap="sm" wrap>
            <Button onClick={onCancel}>Not now</Button>
            <Button variant="filled" size="md" onClick={onAccept}>
              Compare emoji
            </Button>
          </Row>
        </Stack>
      )
    case 'waiting':
      return (
        <Row gap="sm" wrap>
          <p className="text-sm text-on-surface-variant">Waiting for {name}</p>
          <Button onClick={onCancel}>Cancel</Button>
        </Row>
      )
    case 'compare':
    case 'confirmed':
      return (
        <Stack gap="sm" data-sas-emoji>
          <p className="text-sm text-on-surface-variant">
            Do these match what {name} sees, in the same order?
          </p>
          <Surface pad="sm" tone="base" radius="lg" look="@container">
            <Grid cols={2} gap="sm" look="@2xs:grid-cols-4 text-center wrap-anywhere">
              {(mine.emoji ?? []).map((i, at) => (
                <Stack key={at} gap="2xs" align="center">
                  <span className="text-2xl" aria-hidden>
                    {SAS_EMOJI[i]?.emoji}
                  </span>
                  <span className="text-xs text-on-surface-variant">{SAS_EMOJI[i]?.name}</span>
                </Stack>
              ))}
            </Grid>
          </Surface>
          {mine.state === 'confirmed' ? (
            <p role="status" className="text-sm text-on-surface-variant">
              Waiting for {name} to confirm
            </p>
          ) : (
            <Row gap="sm" wrap>
              <Button onClick={onCancel}>They don&apos;t match</Button>
              <Button variant="filled" size="md" onClick={onConfirm}>
                They match
              </Button>
            </Row>
          )}
        </Stack>
      )
    case 'verified':
      return (
        <p role="status" className="text-sm text-status-green">
          {name} is verified.
        </p>
      )
    case 'failed':
      return (
        <Stack gap="sm">
          <p role="status" className="text-sm text-error">
            {FAILED[mine.reason ?? ''] ?? 'The check was cancelled. Nothing was marked.'}
          </p>
          <Button place="w-fit" onClick={onRetry}>
            Try again
          </Button>
        </Stack>
      )
  }
}

// The dialog that verifies someone, an account or a P2P contact: who they are with their mark,
// what to know first (`children` hold the warnings and the panels), and Close with "Mark as
// verified" where it applies (`onVerify`).
export function VerifyFrame({
  title,
  mark,
  name,
  standing,
  layer,
  data,
  onClose,
  onVerify,
  children,
}: {
  title: 'Verify' | 'Verify contact'
  mark: ReactNode
  name: ReactNode
  // What the mark says in words.
  standing: string
  layer?: 'confirm'
  data?: Record<`data-${string}`, string>
  onClose: () => void
  onVerify: (() => void) | null
  children: ReactNode
}) {
  return (
    <Dialog title={title} onClose={onClose} full layer={layer}>
      <Stack gap="md" {...data}>
        <Row gap="sm" lineGap="2xs" wrap>
          <Row as="span" gap="sm">
            {mark}
            {name}
          </Row>
          <span className="text-sm text-on-surface-variant">{standing}</span>
        </Row>
        {children}
        <Row gap="sm" justify="end" wrap>
          <Button onClick={onClose}>Close</Button>
          {onVerify && (
            <Button variant="filled" size="md" onClick={onVerify}>
              Mark as verified
            </Button>
          )}
        </Row>
      </Stack>
    </Dialog>
  )
}

// A warning to read before trusting a key.
export function VerifyAlert({
  children,
  data,
}: {
  children: ReactNode
  data?: Record<`data-${string}`, string>
}) {
  return (
    <Surface role="alert" pad="md" tone="error" radius="lg" {...data}>
      <p className="text-sm">{children}</p>
    </Surface>
  )
}
