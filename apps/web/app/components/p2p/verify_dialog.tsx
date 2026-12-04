'use client'
import { Name, useNameLabel } from '../name'
import { p2pName, unnamed } from '../../lib/names'
import { Button } from '../controls'
import { Row, Stack, Surface } from '../layout'
import { EmojiPanel, VerifyPanels, type VerifyMode, type VerifyResult } from '../verify_dialog'
import { withP2pIdentity } from '../../lib/client/p2p_react'

import { useP2pApp, useP2p } from '../../lib/client/p2p_react'

import { useMemo, useState } from 'react'
import { useStore } from '../../lib/store'

import { displayName, shieldOf, warningText } from '../../lib/p2p/contacts'
import { fingerprint } from '../../lib/p2p/keys'
import { safetyGroups } from '../../lib/p2p/safety'
import { Dialog } from '../ui'
import { ContactShield, shieldText } from './p2p_badge'

const MODES: readonly VerifyMode[] = ['number', 'show', 'scan', 'emoji']

function VerifyDialogBody({ ik, tab }: { ik: string; tab?: VerifyMode }) {
  const identity = useP2pApp()!
  const { p2p } = identity

  const contact = useP2p(s => s.contacts.find(c => c.ik === ik))
  const me = useP2p(s => s.ik)
  const sas = useP2p(s => s.sas)
  const quantum = useP2p(s => s.quantum[ik])
  const all = useP2p(s => s.contacts)
  const streamer = useStore(s => s.streamer)
  const [mode, setMode] = useState<VerifyMode>(tab ?? 'number')
  const [result, setResult] = useState<VerifyResult | null>(null)
  const code = useMemo(() => (mode === 'show' ? p2p.verifyCode(ik) : null), [mode, ik])
  const groups = useMemo(() => (me ? safetyGroups(me, ik, p2p.limits().misc) : []), [me, ik])
  const lookalike = contact?.warning ? all.find(c => c.ik === contact.warning) : undefined
  const called = useNameLabel(p2pName(lookalike ? displayName(lookalike) : ''), 'a contact')
  if (!contact || !me) return null
  const shield = shieldOf(contact)

  const scanned = async (text: string) => {
    const r = await p2p.scanVerify(ik, text)
    setResult(r ?? { ok: false, text: "Couldn't check that code" })
  }

  return (
    <Dialog title="Verify contact" onClose={p2p.closeDialog} full>
      <Stack gap="lg">
        <Row gap="sm">
          <ContactShield kind={shield} size={20} />
          <Name of={p2pName(displayName(contact))} look="min-w-0 truncate font-medium" />
          <span className="text-sm text-on-surface-variant">{shieldText(shield)}</span>
        </Row>
        {quantum === 'rival' ? (
          <Surface role="alert" pad="md" tone="error" radius="lg" data-quantum="rival">
            <p className="text-sm">
              A second quantum-safe key for this contact was refused. Compare the safety number in
              person before you trust it.
            </p>
          </Surface>
        ) : (
          <p className="text-sm text-on-surface-variant" data-quantum={quantum ?? 'no'}>
            {quantum === 'safe'
              ? 'Quantum-safe: their app showed a post-quantum key for this contact.'
              : 'Not quantum-safe: their app has not shown a post-quantum key yet.'}
          </p>
        )}
        {contact.warning && (
          <Surface role="alert" pad="md" tone="error" radius="lg">
            <p className="text-sm">
              {warningText(lookalike ? called : unnamed('a contact'))} Compare the safety number in
              person before you trust it.
            </p>
          </Surface>
        )}
        <VerifyPanels
          modes={MODES}
          mode={mode}
          onMode={m => {
            setMode(m)
            setResult(null)
          }}
          groups={groups}
          keyLine={<>Their key {fingerprint(ik)}</>}
          numberNote={
            <>
              Compare these numbers with <Name of={p2pName(displayName(contact))} />, in person or
              on a call. If they match, nobody is in between.
            </>
          }
          showNote={
            <>
              Let <Name of={p2pName(displayName(contact))} /> scan this. When it matches, you both
              see each other as verified.
            </>
          }
          code={code}
          pastePlaceholder="Or paste their code (rcv1.…)"
          onScan={t => void scanned(t)}
          emoji={
            <EmojiPanel
              name={<Name of={p2pName(displayName(contact))} />}
              view={sas?.ik === ik ? sas : null}
              onStart={() => p2p.sasStart(ik)}
              onAccept={p2p.sasAccept}
              onConfirm={p2p.sasConfirm}
              onCancel={p2p.sasCancel}
              onRetry={p2p.sasDismiss}
            />
          }
          hidden={streamer}
          result={result}
        />
        <Row gap="sm" justify="end" wrap>
          <Button onClick={p2p.closeDialog}>Close</Button>
          {!contact.verified && (
            <Button
              variant="filled"
              size="md"
              onClick={() => {
                void p2p.markVerified(ik)
                setResult({ ok: true, text: 'Verified' })
              }}
            >
              Mark as verified
            </Button>
          )}
        </Row>
      </Stack>
    </Dialog>
  )
}

export const VerifyDialog = withP2pIdentity(VerifyDialogBody)
