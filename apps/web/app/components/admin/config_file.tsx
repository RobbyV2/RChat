'use client'

import { useState } from 'react'
import type { ConfigBinding, ConfigFileView, ConfigReloadResult } from '../../lib/api/gen'
import { ask, ops, sendTo } from '../../lib/asks'
import { useAccount } from '../../lib/client/react'
import { handleName } from '../../lib/names'
import { ROW_INSET } from '../../lib/layout'
import { sharing } from '../../lib/platform'
import { Button, CheckRow } from '../controls'
import { Covered } from '../covered'
import { Inset, Row, Stack, Surface } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { useConfirmation } from '../sso/use_confirmation'
import { loadConfig } from './config_state'

function Bindings({ bindings }: { bindings: ConfigBinding[] }) {
  if (!bindings.length) return null
  return (
    <Stack as="ul" gap="xs" text="sm">
      {bindings.map(b => (
        <li key={b.uid}>
          <Name of={handleName(b.username)} look="font-medium break-all" />
          {' → '}UID {b.uid}, created {new Date(b.created_at * 1000).toLocaleDateString()}
        </li>
      ))}
    </Stack>
  )
}

function Messages({ lines }: { lines: string[] }) {
  return (
    <>
      {lines.map((line, i) => (
        <Covered as="p" what="value" key={i} look="break-words">
          {line}
        </Covered>
      ))}
    </>
  )
}

export function ConfigFile({ file }: { file: ConfigFileView }) {
  const account = useAccount()
  const current = useConfirmation()
  const [users, setUsers] = useState(false)
  const [preview, setPreview] = useState<ConfigReloadResult | null>(null)
  const [notice, setNotice] = useState('')
  const { busy, run, error } = useAction()
  const { locked } = file

  // The confirmation includes the exact identities shown. The server reads its
  // own source again and rejects an intervening change of account ownership.
  const reload = (checked: ConfigReloadResult | null) =>
    run(async () => {
      if (!current()) return
      setNotice('')
      try {
        const answer = await sendTo(
          account,
          ask.call(ops.admin_config_reload, {
            body: { check: !checked, bindings: checked?.bindings ?? [] },
          })
        )
        if (!current()) return
        if (answer.applied) {
          setPreview(null)
          setNotice('Config file applied.')
          loadConfig(account)
        } else setPreview(answer)
      } catch (e) {
        if (!current()) return
        setPreview(null)
        loadConfig(account)
        throw e
      }
    })

  const download = () =>
    run(async () => {
      if (!current()) return
      setNotice('')
      const response = await sendTo(
        account,
        ask.call(ops.admin_config_export, { query: { users } })
      )
      const file = await response.blob()
      if (current() && !sharing(account, current).saveBlob('rchat.toml', file))
        throw new Error('Could not save the configuration file.')
    })

  return (
    <Stack gap="xs" text="sm">
      <Inset pad={ROW_INSET.pad} inset="sides" gap="2xs" look="wrap-anywhere">
        {file.path ? (
          <Covered as="code" what="value" look="break-all">
            {file.path}
          </Covered>
        ) : (
          <p>No config file is set on this copy.</p>
        )}
        {file.applied_at != null && (
          <p>
            Applied {new Date(file.applied_at * 1000).toLocaleString()}{' '}
            {file.applied_by && `by ${file.applied_by}`}
          </p>
        )}
        <p className="text-on-surface-variant">
          Locked settings {locked.settings} · Profiles {locked.profiles} · Codes {locked.codes} ·
          Accounts {locked.accounts}
        </p>
        {file.bindings.length > 0 && (
          <>
            <p>Accounts bound on the last apply</p>
            <Bindings bindings={file.bindings} />
          </>
        )}
        {!preview && (
          <>
            {file.errors.length > 0 && (
              <div role="alert" className="text-error">
                <Messages lines={file.errors} />
              </div>
            )}
            <Messages lines={file.warnings} />
          </>
        )}
      </Inset>
      {preview ? (
        <Surface tone="base" radius="lg" pad="md" gap="sm">
          <p className="font-medium">Apply the config file on this copy?</p>
          <p>
            This can change account access, revoke registration codes and sign out accounts whose
            administrator status changes.
          </p>
          <Messages lines={preview.warnings} />
          {preview.bindings.length > 0 && (
            <>
              <p>Verify these new account bindings. Each name stays bound to this account ID.</p>
              <Bindings bindings={preview.bindings} />
            </>
          )}
          <Row gap="sm" wrap justify="end">
            <Button disabled={busy} onClick={() => setPreview(null)}>
              Cancel
            </Button>
            <Button variant="filled" busy={busy} onClick={() => void reload(preview)}>
              Apply config file
            </Button>
          </Row>
        </Surface>
      ) : (
        <Row gap="xs" wrap lineGap="none">
          {file.path && (
            <Button variant="filled" busy={busy} onClick={() => void reload(null)}>
              Reload config file
            </Button>
          )}
          <Button disabled={busy} onClick={() => void download()}>
            Export TOML
          </Button>
          <CheckRow
            place="w-fit"
            label="Include accounts"
            checked={users}
            disabled={busy}
            onChange={setUsers}
          />
        </Row>
      )}
      {notice && <p role="status">{notice}</p>}
      {error && (
        <Covered as="p" role="alert" what="value" look="break-words text-error">
          {error}
        </Covered>
      )}
    </Stack>
  )
}
