'use client'

import { ArrowLeft } from 'lucide-react'
import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { useP2pApp } from '../lib/client/p2p_react'
import { useAccount } from '../lib/client/react'
import { useCountdown } from '../lib/countdown'
import type { HereRequest, HereResult } from '../lib/here_request'
import { placeShareUrl } from '../lib/message_links'
import { notAName } from '../lib/names'
import { closePalette, setPaletteView } from '../lib/palette_store'
import { built } from '../lib/place/live'
import { useLive } from '../lib/place/react'
import { charCount } from '../lib/rules'
import { errorText } from '../lib/slices/ctx'
import { clock } from '../lib/slowmode'
import { Button, IconButton, SwitchRow } from './controls'
import { Inset, Row, Stack } from './layout'
import { InlinePlaceLink, PlaceLinkScope } from './place_links'
import { CopyButton } from './share_code'
import { fieldCls } from './ui'

export function PaletteHere({ request }: { request: HereRequest }) {
  const account = useAccount()
  const app = useP2pApp()
  const field = request.field
  const [value, setValue] = useState(field?.initial ?? '')
  const [confirmed, setConfirmed] = useState<string | null>(null)
  const [error, setError] = useState('')
  const [result, setResult] = useState<HereResult | null>(null)
  const [busy, setBusy] = useState(false)
  const pending = useRef(false)
  const control = useRef<HTMLElement | null>(null)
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
  const issue = (unavailable && problem) || error || (value.trim() && problem) || ''
  useEffect(() => control.current?.focus(), [request, result])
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
    if (pending.current || result || blocked) return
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
    <Stack gap="none" place="min-h-0 flex-1" data-here-form={request.id}>
      <Inset pad="md" inset="sides" border="bottom">
        <Row gap="sm">
          <IconButton
            icon={ArrowLeft}
            label="Back"
            onClick={() => setPaletteView({ kind: 'list' })}
          />
          <strong>{request.title}</strong>
        </Row>
      </Inset>
      <Inset
        as="form"
        pad="lg"
        gap="md"
        place="min-h-0 overflow-y-auto"
        onSubmit={e => {
          e.preventDefault()
          void submit()
        }}
      >
        {(result || !unavailable) && (
          <PlaceLinkScope links={links} fetches>
            <Row gap="sm" wrap role={result ? 'status' : undefined}>
              {result && <span>{result.message}</span>}
              <InlinePlaceLink index={0} fallback="Conversation" />
            </Row>
          </PlaceLinkScope>
        )}
        {result ? (
          <>
            {result.share && !unavailable && (
              <Row gap="sm">
                <input
                  readOnly
                  aria-label="Invite link"
                  className={fieldCls}
                  value={result.share}
                />
                <CopyButton label="Copy invite link" text={result.share} />
              </Row>
            )}
            <Row gap="sm">
              {result.jump && (
                <Button
                  variant="tonal"
                  ref={holdControl}
                  onClick={() => {
                    closePalette()
                    void result.jump?.()
                  }}
                >
                  Jump
                </Button>
              )}
              <Button ref={result.jump ? undefined : holdControl} onClick={closePalette}>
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
                  <select
                    id={id}
                    ref={holdControl}
                    className={fieldCls}
                    value={value}
                    disabled={busy}
                    aria-describedby={field.hint ? id + '-hint' : undefined}
                    onChange={e => change(e.currentTarget.value)}
                  >
                    {field.choices.map(c => (
                      <option key={c.value} value={c.value}>
                        {c.label}
                      </option>
                    ))}
                  </select>
                ) : field.kind === 'message' ? (
                  <textarea
                    id={id}
                    ref={holdControl}
                    rows={3}
                    className={fieldCls}
                    value={value}
                    disabled={busy}
                    aria-describedby={field.max === undefined ? undefined : id + '-count'}
                    aria-invalid={over || undefined}
                    onChange={e => change(e.currentTarget.value)}
                    onKeyDown={e => {
                      if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
                        e.preventDefault()
                        void submit()
                      }
                    }}
                  />
                ) : (
                  <input
                    id={id}
                    ref={holdControl}
                    className={fieldCls}
                    inputMode={field.kind === 'number' ? 'numeric' : undefined}
                    value={value}
                    disabled={busy}
                    aria-invalid={over || undefined}
                    aria-describedby={field.max === undefined ? undefined : id + '-count'}
                    onChange={e => change(e.currentTarget.value)}
                  />
                )}
                {field.hint && (
                  <p id={id + '-hint'} className="text-xs text-on-surface-variant">
                    {field.hint}
                  </p>
                )}
                {field.max !== undefined && (
                  <span
                    id={id + '-count'}
                    className={over ? 'text-xs text-error' : 'text-xs text-on-surface-variant'}
                  >
                    {count} / {field.max}
                  </span>
                )}
              </Stack>
            )}
            {left > 0 && !unavailable && (
              <p className="text-sm text-on-surface-variant">Slow mode: {clock(left)}</p>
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
              <p role="alert" className="text-sm text-error">
                {issue}
              </p>
            )}
            <Row gap="sm">
              <Button
                type="submit"
                variant="filled"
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
