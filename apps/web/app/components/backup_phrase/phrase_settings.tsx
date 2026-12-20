'use client'
import { ask, sendTo } from '../../lib/asks'
import { useState } from 'react'
import { useAccount, useStore } from '../../lib/client/react'
import { errorText } from '../../lib/slices/ctx'
import { derive, generate, seed } from '../../lib/backup_phrase'
import { b64u } from '../../lib/p2p/canonical'
import { publicOf } from '../../lib/p2p/keys'
import type { LinkedProvider } from '../../lib/types'
import { useConfirmation } from '../sso/use_confirmation'
import { Button } from '../controls'
import { Row } from '../layout'
import { Dialog } from '../ui'
import { PhraseWords } from './phrase_words'
import { ReAuthPrompt } from './reauth_prompt'
import { WordCheck } from './word_check'
import { FxLayer } from '../fx/fx_layer'
import { Celebrate } from '../fx/fun_moments'
import { ops } from '../../lib/asks'

export function PhraseSettings({
  links,
  onSaved,
  label = 'Set or reset backup phrase',
}: {
  links: Pick<LinkedProvider, 'provider' | 'name'>[]
  onSaved?: () => void
  label?: string
}) {
  const [words, setWords] = useState<string[] | null>(null)
  const [saved, setSaved] = useState(false)
  const [offer, setOffer] = useState(false)
  const openE2ee = useStore(s => s.e2eeDialog)
  return (
    <div>
      <Button
        onClick={() => {
          setSaved(false)
          setWords(generate())
        }}
      >
        {label}
      </Button>
      {saved && (
        <FxLayer area="dialog">
          <p role="status">Backup phrase saved</p>
          <Celebrate />
        </FxLayer>
      )}
      {saved && offer && (
        <Row gap="md" wrap>
          <p className="text-sm text-on-surface-variant">
            Your earlier phrase could still open your earlier key backup.
          </p>
          <Button onClick={() => openE2ee({ kind: 'new_key' })}>Make a new encryption key</Button>
        </Row>
      )}
      {words && (
        <PhraseDialog
          words={words}
          links={links}
          close={() => setWords(null)}
          done={again => {
            setWords(null)
            setSaved(true)
            setOffer(again)
            onSaved?.()
          }}
        />
      )}
    </div>
  )
}
function PhraseDialog({
  words,
  links,
  close,
  done,
}: {
  words: string[]
  links: Pick<LinkedProvider, 'provider' | 'name'>[]
  close(): void
  done(again: boolean): void
}) {
  const acct = useAccount(),
    current = useConfirmation()
  const phraseChanged = useStore(s => s.e2eePhraseChanged)
  const setError = useStore(s => s.setError)
  const [step, setStep] = useState<'save' | 'check' | 'confirm'>('save')
  const [key, setKey] = useState('')
  async function check() {
    const pk = b64u(publicOf(derive(await seed(words), 'account')))
    if (current()) {
      setKey(pk)
      setStep('confirm')
    }
  }
  return (
    <Dialog title="Set backup phrase" layer="confirm" onClose={close}>
      {step === 'save' ? (
        <>
          <p>
            Save these words in order. Confirming replaces your current backup phrase and signs out
            other sessions.
          </p>
          <PhraseWords words={words} />
          <Button variant="filled" size="md" onClick={() => setStep('check')}>
            I saved the words
          </Button>
        </>
      ) : step === 'check' ? (
        <WordCheck
          words={words}
          onDone={ok => {
            if (ok) void check()
          }}
          onSkip={() => void check()}
        />
      ) : (
        <ReAuthPrompt
          purpose="set"
          context={key}
          links={links}
          onBody={async reauth => {
            await sendTo(acct, ask.call(ops.set_phrase, { body: { key, reauth } }))
            const again = await phraseChanged(words).catch(e => {
              setError(errorText(e))
              return false
            })
            if (current()) done(again)
          }}
        />
      )}
    </Dialog>
  )
}
