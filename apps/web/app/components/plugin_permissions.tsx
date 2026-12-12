'use client'

import { useId, useRef, useState } from 'react'
import { confirmationKey, type GrantPrompt } from '../lib/plugins/grants'
import { CSS_NOTE, FULL_ACCESS_NOTE, SANDBOX_NOTE } from '../lib/plugins/perm_text'
import type { ServicePackage } from '../lib/plugins/package'
import { Button, CheckRow } from './controls'
import { Row, Stack } from './layout'
import { protectedPrompts } from './protected_prompt'
import { Masked, TopDialog } from './ui'

export function PluginOrigin({ plugin }: { plugin: ServicePackage }) {
  const signer = plugin.signer
  return (
    <Stack gap="2xs">
      <p className="break-all text-sm">
        {plugin.source ? <bdi>{plugin.source}</bdi> : 'Local file'}
        {' · '}
        {signer ? (
          <span className="font-mono">{signer.fingerprint.match(/.{4}/g)?.join(' ')}</span>
        ) : (
          <span className="font-medium text-error">Unsigned</span>
        )}
      </p>
      <h3 className="break-words font-medium">
        <bdi>
          <Masked text={plugin.name} />
        </bdi>{' '}
        <bdi className="break-all text-sm text-on-surface-variant">{plugin.version}</bdi>
      </h3>
      {signer && (
        <details className="text-sm text-on-surface-variant">
          <summary className="cursor-pointer">Signing key</summary>
          <code className="break-all select-all">{signer.key}</code>
        </details>
      )}
    </Stack>
  )
}

function Review({ question, fullAccess }: { question: GrantPrompt; fullAccess: boolean }) {
  const title = useId()
  const cancel = useRef<HTMLButtonElement>(null)
  const [allowed, setAllowed] = useState<ReadonlySet<string>>(new Set())
  const critical = question.items.flatMap(({ plugin, permissions }) =>
    permissions.filter(p => p.risk === 'C').map(p => confirmationKey(plugin, p.perm))
  )
  const pick = (key: string, checked: boolean) =>
    setAllowed(old => {
      const next = new Set(old)
      if (checked) next.add(key)
      else next.delete(key)
      return next
    })
  const connect = question.kind === 'connect'
  const target = question.scope === 'hosted' ? 'this account' : 'this P2P identity'
  const main = question.requestedBy
  return (
    <TopDialog wide onTop labelledBy={title} onCancel={question.cancel} initialFocus={cancel}>
      <Stack gap="lg" place="min-h-0">
        <h2 id={title} className="text-lg font-medium">
          {connect ? 'Connect plugins?' : 'Allow more access?'}
        </h2>
        <Stack gap="lg" place="min-h-0 overflow-y-auto overscroll-contain">
          <PluginOrigin plugin={main} />
          <Stack gap="xs">
            <p className="text-sm text-on-surface-variant">
              Only for {target} during this session.
            </p>
            {question.combined && <p className="break-all font-medium">{question.combined}</p>}
            {question.addsEgress && (
              <p>
                Granting access also lets these plugins pass on data they already read. Open app
                sessions will close and ask again.
              </p>
            )}
            {question.peers.length > 1 && (
              <p className="break-words text-sm">
                These plugins can share data with each other. The summary includes all of them.
              </p>
            )}
          </Stack>
          {question.items.map(({ plugin, permissions }) => {
            const checks = permissions.filter(p => p.risk === 'C')
            return (
              <Stack as="section" gap="sm" key={plugin.id}>
                {plugin !== main && <PluginOrigin plugin={plugin} />}
                {checks.length > 0 && (
                  <Stack as="fieldset" gap="xs">
                    <legend className="text-sm font-medium">Needs your OK</legend>
                    {checks.map(p => {
                      const key = confirmationKey(plugin, p.perm)
                      return (
                        <CheckRow
                          key={key}
                          label={p.line}
                          checked={allowed.has(key)}
                          onChange={next => pick(key, next)}
                        />
                      )
                    })}
                  </Stack>
                )}
                {permissions
                  .filter(p => p.risk !== 'C')
                  .map(p => (
                    <Stack gap="2xs" key={p.perm}>
                      <p className="text-xs font-medium text-on-surface-variant">{p.label}</p>
                      <p className="break-words text-sm">{p.line}</p>
                    </Stack>
                  ))}
                {permissions.some(p => p.perm === 'ui:css') && (
                  <p className="text-sm text-on-surface-variant">{CSS_NOTE}</p>
                )}
                {!permissions.length && <p className="text-sm">No device permissions requested.</p>}
              </Stack>
            )
          })}
          {!connect &&
            question.peers.filter(p => p !== main).map(p => <PluginOrigin key={p.id} plugin={p} />)}
          <p className="text-sm text-on-surface-variant">
            {fullAccess ? FULL_ACCESS_NOTE : SANDBOX_NOTE} Only allow plugins you trust.
          </p>
        </Stack>
        <Row gap="sm" justify="end" place="shrink-0" wrap>
          <Button size="md" ref={cancel} onClick={question.cancel}>
            Cancel
          </Button>
          <Button
            size="md"
            variant="filled"
            disabled={!critical.every(key => allowed.has(key))}
            onClick={event => {
              if (event.nativeEvent.isTrusted) question.accept([...allowed])
            }}
          >
            {connect ? 'Connect' : 'Allow'}
          </Button>
        </Row>
      </Stack>
    </TopDialog>
  )
}

export function pluginPermissionScreen(styles: readonly CSSStyleSheet[]) {
  const { Screen, present, dispose } = protectedPrompts<GrantPrompt>(styles)
  return {
    present,
    dispose,
    Dialog({ fullAccess }: { fullAccess: boolean }) {
      return <Screen>{q => <Review key={q.id} question={q} fullAccess={fullAccess} />}</Screen>
    },
  }
}
