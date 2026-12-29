'use client'

import { useId, useMemo, useState } from 'react'
import { refusalOf } from '../../lib/api_errors'
import {
  grantChoices,
  grantMember,
  grantRequest,
  supportedGrant,
  type GrantRequest,
  type RecordGrant,
} from '../../lib/apps/record_tools'
import { useClock } from '../../lib/client/react'
import { useMask } from '../../lib/store'
import { fullTime } from '../../lib/timestamps'
import { Button, CheckRow, Select, TextField } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { Loaded } from '../loaded'
import { NameInput } from '../name'
import { useElapsed } from '../notices'
import { FieldError, Masked } from '../ui'
import { Author, RecordError } from './records_fields'
import { useRecordTool, type ToolContext } from './record_tools_shared'
import { FieldGrid } from './view_layout'

function GrantInfo({
  context,
  grant,
}: {
  context: ToolContext
  grant: Pick<RecordGrant, 'who' | 'priv' | 'expires'>
}) {
  const name = grantMember(grant.who)
  const privilege = grantChoices(context.app).find(p => p.name === grant.priv)
  return (
    <Stack gap="xs" look="wrap-anywhere">
      <Row gap="sm" wrap>
        {name ? (
          <Author author={name} />
        ) : (
          <span>{!grant.who || grant.who === 'u:' ? 'Anonymous' : 'Unsupported recipient'}</span>
        )}
        <strong>
          <Masked text={privilege?.label || grant.priv} />
        </strong>
        {privilege?.label && privilege.label !== grant.priv && <code>{grant.priv}</code>}
      </Row>
      <p className="text-sm text-on-surface-variant">
        {grant.expires != null ? 'Ends ' + fullTime(grant.expires) : 'No end date'}
      </p>
    </Stack>
  )
}

export function GrantItem({
  context,
  grant,
  busy,
  revoke,
}: {
  context: ToolContext
  grant: RecordGrant
  busy: boolean
  revoke: (cascade?: boolean) => void
}) {
  const [confirm, setConfirm] = useState(false)
  const [cascade, setCascade] = useState(false)
  const clock = useClock()
  const { app, record } = context
  const end = useMemo(
    () => (grant.expires == null ? null : clock.elapsed() + (grant.expires - clock.now())),
    [clock, grant.expires]
  )
  const now = useElapsed(end)
  if (grant.scope !== record.id || (end != null && end <= now)) return null
  return (
    <Surface as="li" pad="md" gap="sm" tone="low" look="wrap-anywhere">
      <GrantInfo context={context} grant={grant} />
      {grant.can_regrant && <p>This member may share the same access.</p>}
      {supportedGrant(app, record, grant) &&
        (confirm ? (
          <Stack gap="sm">
            <p>
              Revoke this grant on record <code>{record.id}</code>?
            </p>
            <CheckRow
              label="Also revoke access passed on from this grant"
              checked={cascade}
              onChange={setCascade}
            />
            <Row gap="sm" wrap>
              <Button size="md" variant="filled-danger" busy={busy} onClick={() => revoke(cascade)}>
                Confirm revoke
              </Button>
              <Button size="md" disabled={busy} onClick={() => setConfirm(false)}>
                Cancel
              </Button>
            </Row>
          </Stack>
        ) : (
          <Button
            size="md"
            disabled={busy}
            variant="danger"
            place="self-start"
            onClick={() => setConfirm(true)}
          >
            Revoke access
          </Button>
        ))}
    </Surface>
  )
}

function GrantForm({
  context,
  busy,
  grant,
  clear,
}: {
  context: ToolContext
  busy: boolean
  grant: (request: GrantRequest) => void
  clear: () => void
}) {
  const clock = useClock()
  const mask = useMask()
  const privileges = grantChoices(context.app)
  const [member, setMember] = useState('')
  const [choice, setChoice] = useState(privileges[0]?.name)
  const [date, setDate] = useState('')
  const [pass, allowPassing] = useState(false)
  const [request, setRequest] = useState<GrantRequest>()
  const [error, setError] = useState<unknown>()
  const issue = error ? refusalOf(error) : null
  const errorId = useId()
  const review = () => {
    clear()
    setError(undefined)
    try {
      setRequest({ ...grantRequest(member, choice, date, clock.now()), can_regrant: pass })
    } catch (error) {
      setError(error)
    }
  }

  if (!privileges.some(p => p.name === choice)) return null
  if (request)
    return (
      <Surface pad="md" gap="sm" border tone="base" look="wrap-anywhere">
        <strong>
          Grant access to record <code>{context.record.id}</code>?
        </strong>
        <GrantInfo context={context} grant={request} />
        {request.can_regrant && <p>The recipient may pass this privilege on to another member.</p>}
        <p className="text-sm">
          This grant applies only inside this app. It does not add anyone to the server.
        </p>
        <Row gap="sm" wrap>
          <Button size="md" variant="filled" busy={busy} onClick={() => grant(request)}>
            Confirm grant
          </Button>
          <Button
            size="md"
            disabled={busy}
            onClick={() => {
              clear()
              setRequest(undefined)
            }}
          >
            Back
          </Button>
        </Row>
      </Surface>
    )
  return (
    <Stack
      as="form"
      gap="sm"
      autoComplete="off"
      onSubmit={e => {
        e.preventDefault()
        review()
      }}
    >
      <Stack as="fieldset" gap="sm" disabled={busy} place="min-w-0">
        <FieldGrid>
          <Stack gap="xs" as="label" text="sm">
            Member username
            <NameInput
              required
              value={member}
              aria-invalid={issue?.fields.includes('who')}
              aria-describedby={issue?.fields.includes('who') ? errorId : undefined}
              onChange={e => {
                setMember(e.target.value)
                setError(undefined)
              }}
            />
          </Stack>
          <Select label="Privilege" value={choice} fill onChange={e => setChoice(e.target.value)}>
            {privileges.map(p => (
              <option key={p.name} value={p.name}>
                {mask(p.label || p.name)}
              </option>
            ))}
          </Select>
        </FieldGrid>
        <TextField
          label="End date and time (optional, within 365 days)"
          type="datetime-local"
          value={date}
          wrong={issue?.fields.includes('expires')}
          aria-describedby={issue?.fields.includes('expires') ? errorId : undefined}
          onChange={e => {
            setDate(e.target.value)
            setError(undefined)
          }}
        />
        <CheckRow
          label="Allow this member to share the same access"
          checked={pass}
          onChange={allowPassing}
        />
        <FieldError id={errorId} message={issue?.message ?? null} />
        <Button
          type="submit"
          variant="tonal"
          size="md"
          place="self-start"
          disabled={!member.trim()}
        >
          Review grant
        </Button>
      </Stack>
    </Stack>
  )
}

export function RecordGrants({ context }: { context: ToolContext }) {
  const { app, tools } = context
  const [notice, setNotice] = useState('')
  const [history, setHistory] = useState<number[]>([])
  const after = history.at(-1)
  const { load, busy, change, error, refresh, clear } = useRecordTool(
    context,
    signal => tools.grants(after, signal),
    [after]
  )
  const back = () => {
    clear()
    setHistory(history.slice(0, -1))
  }
  return (
    <Stack gap="sm">
      <Row gap="sm" justify="between" wrap>
        <strong>Record access</strong>
        <Button size="md" disabled={busy} onClick={refresh}>
          Refresh grants
        </Button>
      </Row>
      <RecordError app={app} error={error} />
      {!busy && !error && notice && <p role="status">{notice}</p>}
      <Loaded load={load} what="record grants">
        {grants => (
          <Stack gap="sm">
            {!after && (
              <GrantForm
                context={context}
                busy={busy}
                clear={clear}
                grant={request =>
                  change(
                    signal => tools.grant(request, signal),
                    () => setNotice('Access granted.')
                  )
                }
              />
            )}
            {grants.length === 0 && (
              <p>{after ? 'No more grants.' : 'No direct grants on this record.'}</p>
            )}
            <Stack as="ul" gap="sm" aria-label="Direct grants on this record">
              {grants.map(grant => (
                <GrantItem
                  key={JSON.stringify([grant.id, grant.who, grant.priv, grant.expires])}
                  context={context}
                  grant={grant}
                  busy={busy}
                  revoke={cascade =>
                    change(
                      signal => tools.revoke(grant, signal, cascade),
                      () => {
                        setNotice('Grant revoked.')
                        if (after && grants.length === 1) back()
                      }
                    )
                  }
                />
              ))}
            </Stack>
            <Row gap="sm" wrap>
              {after != null && (
                <Button size="md" disabled={busy} onClick={back}>
                  Previous grants
                </Button>
              )}
              {grants.length === 50 && (
                <Button
                  size="md"
                  disabled={busy}
                  onClick={() => {
                    clear()
                    setHistory([...history, grants[grants.length - 1].id])
                  }}
                >
                  Next grants
                </Button>
              )}
            </Row>
          </Stack>
        )}
      </Loaded>
    </Stack>
  )
}
