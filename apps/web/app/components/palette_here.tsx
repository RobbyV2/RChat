'use client'

import { ArrowLeft } from 'lucide-react'
import { useId, useLayoutEffect, useMemo, useRef, useState } from 'react'
import { useP2pApp } from '../lib/client/p2p_react'
import { useAccount } from '../lib/client/react'
import { useCountdown } from '../lib/countdown'
import type { HereRequest, HereResult } from '../lib/here_request'
import { sendKey } from '../lib/keys'
import { placeShareUrl } from '../lib/message_links'
import { notAName } from '../lib/names'
import { closePalette, setPaletteView } from '../lib/palette_store'
import { built } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import { charCount } from '../lib/rules'
import { errorText } from '../lib/slices/ctx'
import { clock } from '../lib/slowmode'
import { Button, IconButton, Select, SwitchRow, TextField, TextArea } from './controls'
import { Inset, Row, Stack } from './layout'
import { showInPalette } from './palette_focus'
import { InlinePlaceLink, PlaceLinkScope } from './place_links'
import { CopyButton } from './share_code'

export function PaletteHere({ request }: { request: HereRequest }) {
  const account = useAccount()
  const app = useP2pApp()
  const field = request.field
  const Icon = request.icon
  const [value, setValue] = useState(field?.initial ?? '')
  const [confirmed, setConfirmed] = useState<string | null>(null)
  const [error, setError] = useState('')
  const [result, setResult] = useState<HereResult | null>(null)
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const control = useRef<HTMLElement | null>(null)
  const back = useRef<HTMLButtonElement>(null)
  const id = useId()
  const links = useMemo(
    () => [{ href: placeShareUrl(account.shareOrigin, request.place), target: request.place }],
    [account, request]
  )
  const checks = useMemo(() => {
    const get = built(
      () => {
        const state = request.inspect(value)
        return [state.problem, !!state.unavailable, state.until ?? 0, state.confirm] as const
      },
      ([problem, unavailable, until, confirm]) => ({ problem, unavailable, until, confirm })
    )
    return {
      get,
      subscribe: (changed: () => void) => {
        const off = [
          account.store.subscribe(changed),
          account.identities.subscribe(changed),
          account.viewing.useViewing.subscribe(changed),
          app?.useP2p.subscribe(changed),
        ]
        return () => off.forEach(stop => stop?.())
      },
    }
  }, [account, app, request, value])
  const { problem, unavailable, until, confirm } = useLive(checks)
  const left = useCountdown(until)
  const count = charCount(value)
  const over = field?.max !== undefined && count > field.max
  const blocked =
    !!problem || unavailable || left > 0 || over || (!!confirm && confirmed !== confirm)
  const issue = unavailable
    ? problem || 'This command is no longer available here.'
    : error || (value.trim() && problem) || ''
  const description = [
    field?.hint && id + '-hint',
    field?.kind === 'message' && id + '-keys',
    field?.max !== undefined && id + '-count',
    left > 0 && id + '-slow',
    issue && id + '-problem',
  ]
    .filter(Boolean)
    .join(' ')
  const validity = {
    wrong: over || (!!issue && !!problem),
    'aria-describedby': description || undefined,
  }
  useLayoutEffect(() => {
    const target = control.current
    if (!target || target.matches(':disabled')) back.current?.focus({ preventScroll: true })
    else {
      target.focus({ preventScroll: true })
      showInPalette(target.closest('form'), target)
    }
  }, [request, result, unavailable])
  const ownsForm = () => {
    const palette = account.palettePrefs.usePaletteUi.getState()
    return (
      palette.open &&
      palette.actor === account &&
      palette.view.kind === 'here' &&
      palette.view.request === request
    )
  }
  const submit = async () => {
    if (pending.current || result || blocked || !ownsForm()) return
    pending.current = true
    setBusy(true)
    setError('')
    try {
      const answer = await request.run(value, !!confirm && confirmed === confirm)
      if (!ownsForm()) return
      if (answer.opened) closePalette()
      else setResult(answer)
    } catch (err) {
      if (ownsForm()) setError(errorText(err))
    } finally {
      pending.current = false
      setBusy(false)
    }
  }
  const change = (next: string) => {
    setValue(next)
    setConfirmed(null)
    setError('')
  }
  const holdControl = (node: HTMLElement | null) => {
    control.current = node
  }
  return (
    <Stack gap="none" place="min-h-0 flex-auto" data-here-form={request.id}>
      <Inset pad="md" inset="sides" border="bottom" place="shrink-0">
        <Row gap="sm">
          <IconButton
            ref={back}
            icon={ArrowLeft}
            label="Back"
            size="lg"
            onClick={() => setPaletteView({ kind: 'list' })}
          />
          <Icon size={18} aria-hidden className="shrink-0 text-primary" />
          <strong id={id + '-title'} className="min-w-0 wrap-anywhere">
            {request.title}
          </strong>
        </Row>
      </Inset>
      <Inset
        as="form"
        pad="lg"
        gap="md"
        place="min-h-0 overflow-y-auto overscroll-contain"
        aria-labelledby={id + '-title'}
        aria-busy={busy}
        onSubmit={e => {
          e.preventDefault()
          void submit()
        }}
      >
        {!unavailable && (
          <PlaceLinkScope links={links} fetches>
            <Row gap="sm" wrap role={result ? 'status' : undefined}>
              {result ? (
                <span>{result.message}</span>
              ) : (
                <span className="text-sm text-on-surface-variant">In</span>
              )}
              <InlinePlaceLink index={0} fallback="Conversation" />
            </Row>
          </PlaceLinkScope>
        )}
        {result ? (
          <>
            {unavailable && <p role="status">Command completed.</p>}
            {result.share && !unavailable && (
              <Row gap="sm">
                <TextField readOnly label="Invite link" labelShown={false} value={result.share} />
                <CopyButton label="Copy invite link" text={result.share} />
              </Row>
            )}
            <Row gap="sm">
              {result.jump && !unavailable && (
                <Button
                  variant="tonal"
                  ref={holdControl}
                  onClick={() => {
                    if (!ownsForm() || request.inspect(value).unavailable) return
                    closePalette()
                    void result.jump?.()
                  }}
                >
                  Jump
                </Button>
              )}
              <Button
                ref={result.jump && !unavailable ? undefined : holdControl}
                onClick={closePalette}
              >
                Done
              </Button>
            </Row>
          </>
        ) : (
          <>
            {field && !unavailable && (
              <Stack gap="xs">
                <label htmlFor={id} className="text-sm font-medium">
                  {field.label}
                </label>
                {field.choices ? (
                  <Select
                    id={id}
                    ref={holdControl}
                    named="outside"
                    value={value}
                    disabled={busy}
                    {...validity}
                    onChange={e => change(e.currentTarget.value)}
                  >
                    {field.choices.map(c => (
                      <option key={c.value} value={c.value}>
                        {c.label}
                      </option>
                    ))}
                  </Select>
                ) : field.kind === 'message' ? (
                  <TextArea
                    id={id}
                    ref={holdControl}
                    rows={3}
                    named="outside"
                    value={value}
                    disabled={busy}
                    {...validity}
                    onChange={e => change(e.currentTarget.value)}
                    onKeyDown={e => {
                      if (sendKey(e) && !e.altKey && !e.ctrlKey && !e.metaKey) {
                        e.preventDefault()
                        if (!e.repeat) void submit()
                      }
                    }}
                  />
                ) : (
                  <TextField
                    id={id}
                    ref={holdControl}
                    named="outside"
                    inputMode={field.kind === 'number' ? 'numeric' : undefined}
                    value={value}
                    disabled={busy}
                    {...validity}
                    onChange={e => change(e.currentTarget.value)}
                  />
                )}
                {field.hint && (
                  <p id={id + '-hint'} className="text-xs text-on-surface-variant">
                    {field.hint}
                  </p>
                )}
                {(field.kind === 'message' || field.max !== undefined) && (
                  <Row gap="xs" wrap>
                    {field.kind === 'message' && (
                      <span id={id + '-keys'} className="text-xs text-on-surface-variant">
                        Enter to submit, Shift+Enter for a new line
                      </span>
                    )}
                    {field.max !== undefined && (
                      <span
                        id={id + '-count'}
                        className={
                          over
                            ? 'ml-auto text-xs text-error'
                            : 'ml-auto text-xs text-on-surface-variant'
                        }
                      >
                        {count} / {field.max}
                      </span>
                    )}
                  </Row>
                )}
              </Stack>
            )}
            {left > 0 && !unavailable && (
              <p id={id + '-slow'} className="text-sm text-on-surface-variant">
                Slow mode: {clock(left)}
              </p>
            )}
            {confirm && !unavailable && (
              <SwitchRow
                label="Post the invite code here"
                hint={notAName(confirm)}
                hintId={id + '-confirm'}
                checked={confirmed === confirm}
                disabled={busy}
                onClick={() => setConfirmed(confirmed === confirm ? null : confirm)}
              />
            )}
            {issue && (
              <p id={id + '-problem'} role="alert" className="text-sm wrap-anywhere text-error">
                {issue}
              </p>
            )}
            <Row gap="sm">
              {busy && (
                <span role="status" className="text-sm text-on-surface-variant">
                  Working…
                </span>
              )}
              <Button
                type="submit"
                variant="filled"
                place="ml-auto"
                ref={field ? undefined : holdControl}
                disabled={blocked}
                busy={busy}
              >
                {request.submitLabel}
              </Button>
            </Row>
          </>
        )}
      </Inset>
    </Stack>
  )
}
