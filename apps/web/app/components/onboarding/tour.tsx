'use client'

import { useState } from 'react'
import { ask, ops } from '../../lib/asks'
import { useStore } from '../../lib/client/react'
import {
  closeAt,
  move,
  showTour,
  stepsFor,
  type Onboarding,
  type StepId,
} from '../../lib/onboarding'
import { PhraseSettings } from '../backup_phrase/phrase_settings'
import { Button } from '../controls'
import { FxLayer } from '../fx/fx_layer'
import { Celebrate } from '../fx/fun_moments'
import { Stack, Row } from '../layout'
import { Loaded, useAccountRequest } from '../loaded'
import { SignInLinks } from '../sso/sign_in_methods'
import { Dialog } from '../ui'
import { Where, Yours, Start } from './steps'

const titles: Record<StepId, string> = {
  phrase: 'Protect your account',
  about: 'Welcome to RChat',
  where: 'Where conversations live',
  safety: 'Choose what you see',
  yours: 'Make RChat yours',
  start: 'Ready to chat',
}

export function OnboardingTour() {
  const name = useStore(s => !s.guest && s.me?.username)
  const active = useStore(
    s => s.settingsLoaded && s.settings.onboarding && !s.activeDialog && !s.authExpired
  )
  const tour = useStore(s => s.tour)
  const phrase = useStore(
    s => s.settings.backup_phrase && s.me?.password_temporary?.change !== 'required'
  )
  if (!name || !active || !showTour(tour)) return null
  return <Tour key={name} tour={tour} steps={stepsFor({ backup_phrase: phrase })} />
}

function Tour({ tour, steps }: { tour: Onboarding; steps: readonly StepId[] }) {
  const save = useStore(s => s.setTour)
  const confirm = useStore(s => s.askConfirm)
  const [saved, setSaved] = useState(false)
  const at = Math.min(tour.step, steps.length - 1)
  const step = steps[at]
  const close = () => save(closeAt(tour, at))
  const next = () => save(move(tour, 1, steps.length))
  const skip = (action: () => void) =>
    confirm({
      title: 'Skip the backup phrase?',
      body: "Without it, you can't recover a forgotten password.",
      confirm: 'Skip',
      action,
    })

  return (
    <Dialog title={titles[step]} onClose={close} full>
      <Stack gap="lg">
        <Row gap="xs" aria-label={`Step ${at + 1} of ${steps.length}`} role="group">
          {steps.map((s, i) => (
            <span
              key={s}
              aria-current={i === at ? 'step' : undefined}
              className={`size-2 rounded-full ${i === at ? 'bg-primary' : 'bg-outline-variant'}`}
            >
              <span className="sr-only">{titles[s]}</span>
            </span>
          ))}
        </Row>
        {step === 'phrase' ? (
          <Phrase
            saved={saved}
            onSaved={() => setSaved(true)}
            next={next}
            skip={skip}
            close={close}
          />
        ) : (
          <>
            <div key={step} aria-live="polite">
              {step === 'about' && (
                <p>
                  You can sign up without an email address. People you chat with can see your
                  username, avatar and the profile details you choose to share.
                </p>
              )}
              {step === 'where' && <Where />}
              {step === 'safety' && (
                <p>
                  Block someone from their profile. In Settings you can filter words and turn on
                  streamer mode to hide names while you share your screen.
                </p>
              )}
              {step === 'yours' && <Yours />}
              {step === 'start' && (
                <FxLayer area="dialog">
                  <Start finish={next} />
                  <Celebrate />
                </FxLayer>
              )}
            </div>
            <Row justify="between" wrap gap="sm">
              {step !== 'start' && (
                <Button size="md" onClick={close}>
                  Skip tour
                </Button>
              )}
              <Row gap="sm" wrap>
                {at > 0 && (
                  <Button size="md" onClick={() => save(move(tour, -1, steps.length))}>
                    Back
                  </Button>
                )}
                <Button variant="filled" size="md" onClick={next}>
                  {step === 'start' ? 'Finish' : 'Next'}
                </Button>
              </Row>
            </Row>
          </>
        )}
      </Stack>
    </Dialog>
  )
}

function Phrase({
  saved,
  onSaved,
  next,
  skip,
  close,
}: {
  saved: boolean
  onSaved(): void
  next(): void
  skip(action: () => void): void
  close(): void
}) {
  const load = useAccountRequest(() => ask.call(ops.recovery_status, {}), [])
  return (
    <Loaded load={load} what="your backup phrase">
      {status => {
        const set = status.set || saved
        return (
          <Stack gap="lg">
            {set ? (
              <p>
                Backup phrase set
                {status.set_at ? ' on ' + new Date(status.set_at * 1000).toLocaleDateString() : ''}.
                Keep your words somewhere private.
              </p>
            ) : (
              <>
                <p>
                  A backup phrase lets you reset your password. Keep the words private, even from
                  the people who run this site.
                </p>
                <SignInLinks>
                  {links => (
                    <PhraseSettings
                      links={links ?? []}
                      label="Add a backup phrase"
                      onSaved={onSaved}
                    />
                  )}
                </SignInLinks>
              </>
            )}
            <Row justify="between" gap="sm" wrap>
              <Button size="md" onClick={() => (set ? close() : skip(close))}>
                Skip tour
              </Button>
              <Button variant="filled" size="md" onClick={() => (set ? next() : skip(next))}>
                {set ? 'Next' : 'Skip this step'}
              </Button>
            </Row>
          </Stack>
        )
      }}
    </Loaded>
  )
}
