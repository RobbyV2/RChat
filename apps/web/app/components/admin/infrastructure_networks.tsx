'use client'

import { useState } from 'react'
import { ask, ops } from '../../lib/asks'
import type { ResultOf } from '../../lib/api/ops'
import { useClock, useStore } from '../../lib/client/react'
import { instanceAddress } from '../../lib/names'
import {
  arnsName,
  meshChanges,
  meshLimits,
  type AddressCard,
  type Infrastructure,
  type MeshDraft,
} from '../../lib/admin/infrastructure_networks'
import { Button, CheckRow, TextField } from '../controls'
import { Covered } from '../covered'
import { Row, Stack, Surface } from '../layout'
import { Name, NameInput } from '../name'
import { PageRow } from '../settings_page'
import { CopyButton } from '../share_code'
import { Dialog, DialogActions, FieldError } from '../ui'
import { useUnsaved } from '../unsaved'
import { OperatorPanel, useOperatorAction } from './infrastructure'
import { EnsAnchorRecord, EnsLookup } from './ens_lookup'
import { HiddenMirrors } from './hidden_mirrors'

const when = (seconds: number) => new Date(seconds * 1000).toLocaleString()

export function CardDetails({ card }: { card: AddressCard }) {
  const expired = card.expires * 1000 <= useClock().now()
  return (
    <Surface pad="md" radius="lg" gap="sm">
      <h3 className="font-medium">
        {card.anchor ? 'Name record anchor' : 'Live card'} · Sequence {card.seq}
      </h3>
      <p className="text-sm">
        Signed {when(card.issued)} · {expired ? 'Expired' : 'Expires'} {when(card.expires)}
      </p>
      <p className="text-sm break-all">
        Card CID · <Covered what="address">{card.cid}</Covered>
      </p>
      <p className="text-sm break-all">
        Signing key · <Covered what="value">{card.kid}</Covered>
      </p>
      <p className="text-sm break-all">
        Web client CID · <Covered what="address">{card.client_cid}</Covered>
      </p>
      {card.self_built && (
        <p className="text-sm">This build has no verified official release manifest.</p>
      )}
      <Row wrap gap="sm">
        <CopyButton text={card.cid} label="Copy card CID" />
        <CopyButton text={card.kid} label="Copy signing key thumbprint" />
      </Row>
      {card.anchor && !expired && <EnsAnchorRecord cid={card.cid} />}
    </Surface>
  )
}

export function AddressSettings({ data, refresh }: { data: Infrastructure; refresh: () => void }) {
  const [renew, setRenew] = useState<'live' | 'anchor' | null>(null)
  const [anchor, setAnchor] = useState<AddressCard | null>(null)
  const { busy, error, submit, clear } = useOperatorAction()
  const close = () => {
    if (!busy) {
      clear()
      setRenew(null)
    }
  }
  const { enabled, renew_days } = data.addresses
  return (
    <Stack gap="sm">
      <details>
        <summary className="cursor-pointer min-h-11 leading-11 text-sm font-medium">
          Listed addresses and responding copy
        </summary>
        <Stack gap="xs" text="sm">
          {data.domains.map(host => (
            <Name key={host} of={instanceAddress(host)} look="wrap-anywhere" />
          ))}
          {!data.domains.length && <p>No addresses listed in discovery.</p>}
          <p className="wrap-anywhere">
            {data.copies.dedicated ? 'Dedicated copy' : 'Shared copy'} ·{' '}
            <Covered what="value">{data.copies.id ?? 'ID assigned at startup'}</Covered>
          </p>
          <Covered what="value" look="wrap-anywhere">
            {data.copies.tags.join(', ') || 'No placement tags'}
          </Covered>
        </Stack>
      </details>
      {enabled ? (
        <p className="text-sm">
          The server signs its address locally and renews the live card every {renew_days}{' '}
          {renew_days === 1 ? 'day' : 'days'}. A CID alone does not mean a public service hosts the
          card.
        </p>
      ) : (
        <p className="text-sm">
          Address cards are off. The server needs NET_CARD, NET_CARD_CLIENT_CID and a public HTTPS
          address.
        </p>
      )}
      {data.card ? (
        <CardDetails card={data.card} />
      ) : (
        enabled && (
          <p role="status" className="text-sm">
            No live card available. Check PUBLIC_URL and signing configuration.
          </p>
        )
      )}
      {enabled && anchor && <CardDetails card={anchor} />}
      <EnsLookup anchor={enabled ? anchor : null} />
      {enabled && (
        <Row gap="sm" wrap>
          <Button onClick={() => setRenew('live')}>Renew live card</Button>
          <Button onClick={() => setRenew('anchor')}>Renew anchor</Button>
        </Row>
      )}
      {renew && (
        <Dialog
          title={renew === 'anchor' ? 'Renew name record anchor' : 'Renew live card'}
          onClose={close}
        >
          <Stack gap="md">
            <p>
              {renew === 'anchor'
                ? 'Signing a new anchor changes its CID. Update external name records yourself after renewal.'
                : 'Issue a new signed card with a higher sequence number and a new CID?'}
            </p>
            <FieldError message={error} />
            <DialogActions onCancel={close} busy={busy}>
              <Button
                variant="filled"
                busy={busy}
                onClick={() =>
                  submit(
                    ask.call(ops.admin_renew_address_card, {
                      query: { anchor: renew === 'anchor' ? 1 : 0 },
                    }),
                    result => {
                      if (result.anchor) setAnchor(result)
                      setRenew(null)
                      refresh()
                    }
                  )
                }
              >
                Renew
              </Button>
            </DialogActions>
          </Stack>
        </Dialog>
      )}
    </Stack>
  )
}

function NameLookup() {
  const instanceId = useStore(s => s.instance?.id)
  const [input, setInput] = useState('')
  const [result, setResult] = useState<ResultOf<typeof ops.resolve_network_name> | null>(null)
  const { busy, error, submit, clear } = useOperatorAction()
  const name = arnsName(input)
  return (
    <Surface pad="md" radius="lg" gap="sm">
      <Stack as="label" text="sm" gap="xs">
        ArNS name
        <NameInput
          value={input}
          autoCapitalize="none"
          spellCheck={false}
          maxLength={63}
          onChange={e => {
            clear()
            setInput(e.target.value)
            setResult(null)
          }}
          disabled={busy}
        />
      </Stack>
      <p className="text-sm">Checking sends the name to the site’s configured gateways.</p>
      <Button
        place="self-start"
        busy={busy}
        disabled={!name}
        onClick={() => {
          if (!name) return
          setResult(null)
          submit(ask.call(ops.resolve_network_name, { path: { name } }), setResult)
        }}
      >
        Check name
      </Button>
      <FieldError message={input && !name ? 'Use a name such as chat_ar.' : error} />
      {result && (
        <Stack gap="xs">
          <Name of={instanceAddress(result.primary)} look="wrap-anywhere font-medium" />
          {instanceId && (
            <p className="text-sm">
              {result.instance_id === instanceId
                ? 'The record matches the local instance ID.'
                : 'The record names a different site ID.'}
            </p>
          )}
          <p className="text-sm wrap-anywhere">
            Only the server has checked the name. Your device must verify it before connecting.
          </p>
          <p className="text-sm break-all">
            Anchor {result.seq} · <Covered what="address">{result.card}</Covered>
          </p>
          <p className="text-sm">Expires {when(result.expires)}</p>
          <p className="text-sm break-all">
            Signing key · <Covered what="value">{result.kid}</Covered>
          </p>
        </Stack>
      )}
    </Surface>
  )
}

export function MeshControls({
  data,
  saved,
}: {
  data: Infrastructure
  saved: (data: Infrastructure) => void
}) {
  const [draft, setDraft] = useState<MeshDraft>({})
  const { busy, error, submit, clear } = useOperatorAction()
  const { mesh, locked } = data
  const patch = meshChanges(mesh, draft, locked)
  const changed = patch && Object.keys(patch).length > 0
  const enabled = draft.mesh ?? mesh.mesh
  const uplink = draft.mesh_uplink ?? mesh.mesh_uplink
  const save = () => {
    if (patch && changed)
      submit(ask.call(ops.admin_update_infrastructure, { body: patch }), next => {
        setDraft({})
        saved(next)
      })
  }
  const reset = () => {
    clear()
    setDraft({})
  }
  const inPage = useUnsaved({
    dirty: patch === null || !!changed,
    valid: patch !== null,
    saving: busy,
    save,
    reset,
  })
  return (
    <Stack
      as="form"
      gap="md"
      onSubmit={e => {
        e.preventDefault()
        save()
      }}
    >
      <h2 className="font-medium">Mesh devices</h2>
      <Stack as="fieldset" gap="sm" disabled={busy} place="min-w-0">
        <PageRow id="mesh">
          <CheckRow
            label="Allow device pairing in eligible spaces"
            checked={enabled}
            disabled={locked.includes('mesh')}
            line={locked.includes('mesh') ? 'Set by server configuration' : undefined}
            onChange={mesh => setDraft({ ...draft, mesh })}
          />
        </PageRow>
        <PageRow id="mesh_uplink">
          <CheckRow
            label="Accept messages from paired devices"
            checked={uplink}
            disabled={locked.includes('mesh_uplink')}
            line={locked.includes('mesh_uplink') ? 'Set by server configuration' : undefined}
            onChange={mesh_uplink => setDraft({ ...draft, mesh_uplink })}
          />
        </PageRow>
        {!enabled && uplink && (
          <p className="text-sm">Uploads will be accepted when mesh is turned on.</p>
        )}
        {meshLimits.map(({ key, label, min, max }) => (
          <PageRow key={key} id={key}>
            <TextField
              label={label}
              disabled={locked.includes(key)}
              type="number"
              min={min}
              max={max}
              step={1}
              required
              value={draft[key] ?? mesh[key]}
              onChange={e => setDraft({ ...draft, [key]: e.target.value })}
            />
            <p className="text-xs text-on-surface-variant">
              {locked.includes(key)
                ? 'Set by server configuration'
                : 'Whole number from ' + min + ' to ' + max}
            </p>
          </PageRow>
        ))}
      </Stack>
      {enabled && uplink && (!mesh.mesh || !mesh.mesh_uplink) && (
        <p className="text-sm">Saving will let paired devices submit messages to this site.</p>
      )}
      <FieldError
        message={patch ? error : 'Enter whole numbers within the limits for each field.'}
      />
      {!inPage && (
        <Row wrap gap="sm">
          <Button type="submit" variant="filled" busy={busy} disabled={!changed}>
            Save mesh settings
          </Button>
          <Button disabled={busy || !Object.keys(draft).length} onClick={reset}>
            Discard edits
          </Button>
        </Row>
      )}
    </Stack>
  )
}

export function NetworksSection() {
  return (
    <Stack gap="lg">
      <OperatorPanel
        id="address_card"
        title="Signed instance address"
        read={signal => ask.call(ops.admin_infrastructure, { signal })}
      >
        {(data, refresh, saved) => (
          <Stack gap="lg">
            <AddressSettings data={data} refresh={refresh} />
            <HiddenMirrors enabled={data.addresses.enabled} refresh={refresh} />
            {data.addresses.arns ? (
              <NameLookup />
            ) : (
              <p className="text-sm">ArNS lookups are off.</p>
            )}
            <MeshControls key={JSON.stringify(data.locked)} data={data} saved={saved} />
          </Stack>
        )}
      </OperatorPanel>
    </Stack>
  )
}
