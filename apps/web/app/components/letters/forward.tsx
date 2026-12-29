'use client'

import { useState, type ReactNode } from 'react'
import { MAX_BYTES, MAX_FILES } from '../../lib/letters/attachments'
import { useCarriers, mixedLabel } from '../../lib/letters/mixed_contacts'
import { Name } from '../name'
import { selectedQuotes, type ForwardQuote, type ForwardSelection } from '../../lib/letters/forward'
import { peerIdOf } from '../../lib/p2p/letters/objects'
import { STAMP_MAX } from '../../lib/timestamps'
import { sizeText } from '../../lib/upload_expiry'
import { CheckRow } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { LetterAddress } from '../remote_profile'
import { MessageTime } from '../timestamp'
import { Masked } from '../ui'

// A quote has no reply or recipient controls. Only the new letter has recipients.
export function ForwardedMessages({
  quotes,
  downloads,
  choice,
  forwarder,
}: {
  quotes: readonly ForwardQuote[]
  downloads?: (quote: ForwardQuote) => ReactNode
  choice?: (quote: ForwardQuote) => ReactNode
  forwarder?: string
}) {
  const carriers = useCarriers()
  const person = (addr: string, author = false) => {
    const contact = mixedLabel(addr, addr, undefined, carriers)
    return contact ? (
      <Name of={contact} look="wrap-anywhere" />
    ) : (
      <LetterAddress address={addr} author={author} />
    )
  }
  return (
    <>
      {quotes.map(quote => (
        <Surface
          key={quote.source}
          as="blockquote"
          pad="sm"
          gap="xs"
          radius="md"
          tone="low"
          look="border-s-2 border-outline"
        >
          {choice?.(quote)}
          <Row gap="xs" lineGap="3xs" align="baseline" wrap>
            <span className="min-w-0 text-sm wrap-anywhere">
              Written by {person(quote.author, true)}
              {forwarder && <> as {person(forwarder)} saw it</>}
            </span>
            {Math.abs(quote.ts) <= STAMP_MAX && (
              <MessageTime
                ts={quote.ts}
                className="ml-auto text-xs tabular-nums wrap-anywhere text-on-surface-variant"
              />
            )}
          </Row>
          {quote.subject && (
            <strong dir="auto" className="wrap-anywhere">
              <Masked text={quote.subject} by={quote.author} />
            </strong>
          )}
          <p dir="auto" className="text-base leading-relaxed wrap-anywhere whitespace-pre-wrap">
            <Masked text={quote.body} by={quote.author} />
          </p>
          {forwarder && !quote.files?.length ? (
            <span className="text-xs text-on-surface-variant">No files included.</span>
          ) : (
            downloads?.(quote)
          )}
        </Surface>
      ))}
    </>
  )
}

// Both composers start with one message and no files. Changing the selected
// messages also resets consent to include their files.
export function useForwardSelection(snapshot?: ForwardSelection) {
  const [previous, setPrevious] = useState(snapshot)
  const [earlier, setEarlier] = useState(false)
  const [skipped, setSkipped] = useState(new Set<string>())
  const [includeFiles, setFiles] = useState(false)
  // Compare the immutable message references. A reused composer cannot
  // carry file consent to another branch, even in the same conversation.
  if (
    previous?.cid !== snapshot?.cid ||
    previous?.quotes.length !== snapshot?.quotes.length ||
    previous?.quotes.some((q, i) => q.source !== snapshot?.quotes[i]?.source)
  ) {
    setPrevious(snapshot)
    setEarlier(false)
    setSkipped(new Set())
    setFiles(false)
  }
  if (!snapshot) return
  const quotes = selectedQuotes(snapshot, earlier, skipped)
  return {
    selection: { cid: snapshot.cid, quotes, includeFiles },
    snapshot,
    earlier,
    setFiles,
    history(on: boolean) {
      setEarlier(on)
      setFiles(false)
    },
    include(source: string, on: boolean) {
      const next = new Set(skipped)
      if (on) next.delete(source)
      else next.add(source)
      setSkipped(next)
      setFiles(false)
    },
  }
}

export function ForwardPreview({
  state,
  filesAllowed,
}: {
  state: NonNullable<ReturnType<typeof useForwardSelection>>
  filesAllowed: boolean
}) {
  const { snapshot, selection, earlier, history, include, setFiles } = state
  const { quotes, includeFiles } = selection
  const files = quotes.flatMap(q => q.files ?? [])
  const bytes = files.reduce((total, f) => total + f.size, 0)
  const excessive = files.length > MAX_FILES || bytes > MAX_BYTES
  return (
    <Stack as="section" gap="sm" aria-label="Forward preview">
      <Row gap="xs" lineGap="3xs" align="baseline" wrap>
        <h3 className="font-semibold">Forwarded messages</h3>
        <span role="status" className="ml-auto text-sm tabular-nums text-on-surface-variant">
          {quotes.length === 1 ? '1 message' : `${quotes.length} messages`} ·{' '}
          {includeFiles ? `${files.length} ${files.length === 1 ? 'file' : 'files'}` : 'No files'}
        </span>
      </Row>
      <p className="text-sm text-on-surface-variant">
        Each copy includes the original author, time, subject and message. Recipient lists stay
        private.
        {quotes.some(q => peerIdOf(q.author)) &&
          ' Recipients will see the public key of each P2P author.'}
      </p>
      {snapshot.quotes.length > 1 && (
        <CheckRow
          label="Include earlier messages on this branch"
          checked={earlier}
          onChange={history}
        />
      )}
      {files.length > 0 && (
        <CheckRow
          label="Include files from these messages"
          line={
            !filesAllowed
              ? 'Attachments are turned off.'
              : excessive
                ? 'Select fewer messages to stay within 10 files and 25 MiB total.'
                : `${files.length} ${files.length === 1 ? 'file' : 'files'} · ${sizeText(bytes)} total`
          }
          checked={includeFiles}
          disabled={(!filesAllowed || excessive) && !includeFiles}
          onChange={setFiles}
        />
      )}
      <ForwardedMessages
        quotes={earlier ? snapshot.quotes : quotes}
        choice={quote =>
          earlier &&
          quote !== snapshot.quotes.at(-1) && (
            <CheckRow
              label="Include this earlier message"
              checked={quotes.includes(quote)}
              onChange={on => include(quote.source, on)}
            />
          )
        }
        downloads={quote =>
          includeFiles &&
          quotes.includes(quote) &&
          quote.files?.map((file, i) => (
            <span key={i} className="text-sm wrap-anywhere">
              <bdi>
                <Masked text={file.name} by={quote.author} file />
              </bdi>{' '}
              · {sizeText(file.size)}
            </span>
          ))
        }
      />
    </Stack>
  )
}
