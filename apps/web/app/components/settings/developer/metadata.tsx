'use client'

import { useState } from 'react'
import type { MetadataPreview } from '../../../lib/api/gen'
import { ask, ops, sendTo } from '../../../lib/asks'
import { useAccount } from '../../../lib/client/react'
import { scopeDef } from '../../../lib/identity/consent'
import { serviceHost } from '../../../lib/identity/metadata'
import { errorText } from '../../../lib/slices/ctx'
import { Button, TextField } from '../../controls'
import { Row, Stack, Surface } from '../../layout'
import { useAction } from '../../loaded'
import { useConfirmation } from '../../sso/use_confirmation'
import { FieldError, Masked } from '../../ui'

function Description({ preview }: { preview: MetadataPreview }) {
  const { url, settings: app } = preview
  const addresses = [
    ...(app.redirect_uris ?? []).map(uri => ['After sign-in', uri]),
    ...(app.post_logout_uris ?? []).map(uri => ['After sign-out', uri]),
    ['Sign-out notifications', app.backchannel_uri],
    ['Start sign-in', app.initiate_login_uri],
    ['Home page', app.homepage_url],
    ['Privacy policy', app.privacy_url],
    ['Terms', app.terms_url],
  ]
  return (
    <Surface gap="sm" pad="md" radius="lg" tone="low">
      <Stack gap="xs">
        <strong className="break-all text-lg">
          <Masked text={serviceHost(url) ?? url} />
        </strong>
        <span className="break-words text-sm">
          <Masked text={app.name} />
        </span>
        {app.description && (
          <p className="break-words">
            <Masked text={app.description} />
          </p>
        )}
      </Stack>
      {addresses.map(
        ([label, uri], i) =>
          uri && (
            <Stack key={i} gap="xs">
              <span className="text-sm text-on-surface-variant">{label}</span>
              <span className="break-all">
                <Masked text={uri} />
              </span>
            </Stack>
          )
      )}
      <p className="font-medium">Permissions it can request</p>
      <ul className="list-inside list-disc text-sm">
        {app.scopes?.map(scope => (
          <li key={scope}>{scopeDef(scope)?.line ?? scope}</li>
        ))}
      </ul>
      <p className="text-sm">
        You’ll own this application. Your display name will appear on its public page and when
        people sign in.
      </p>
    </Surface>
  )
}

export function ServiceDescription({ onAdopt }: { onAdopt?(): void }) {
  const account = useAccount()
  const current = useConfirmation()
  const [address, setAddress] = useState('')
  const [preview, setPreview] = useState<MetadataPreview | null>(null)
  const [adopted, setAdopted] = useState(false)
  const { busy, error, run } = useAction()
  const url = address.trim()
  const review = () =>
    void run(
      async () => {
        if (!current()) return
        const data = await sendTo(account, ask.call(ops.preview_metadata, { body: { url } }))
        if (current() && data.url === url) setPreview(data)
      },
      { text: errorText }
    )
  const adopt = () =>
    void run(
      async () => {
        if (!current() || !preview || preview.url !== url) return
        await sendTo(
          account,
          ask.call(ops.adopt_metadata, { body: { url, fetched_at: preview.fetched_at } })
        )
        if (current()) {
          setAddress('')
          setPreview(null)
          setAdopted(true)
          onAdopt?.()
        }
      },
      { text: errorText }
    )
  return (
    <Stack as="section" gap="md">
      <h3 className="text-base font-medium">Use a service’s description</h3>
      <p className="text-sm text-on-surface-variant">
        Enter the HTTPS address the service provided. Review its details before allowing people to
        sign in.
      </p>
      <TextField
        label="Description address"
        value={address}
        disabled={busy || !!preview}
        placeholder="https://example.com/client.json"
        onChange={event => {
          setAddress(event.target.value)
          setAdopted(false)
        }}
      />
      {preview && <Description preview={preview} />}
      {adopted && <p role="status">You now own this application.</p>}
      {error && <FieldError message={error} />}
      <Row wrap gap="sm">
        {preview ? (
          <>
            <Button disabled={busy} onClick={() => setPreview(null)}>
              Edit address
            </Button>
            <Button variant="filled" disabled={busy} onClick={adopt}>
              Adopt application
            </Button>
          </>
        ) : (
          <Button variant="filled" disabled={busy || !serviceHost(url)} onClick={review}>
            Review description
          </Button>
        )}
      </Row>
    </Stack>
  )
}
