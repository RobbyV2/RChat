'use client'

import { useState } from 'react'
import { ask, ops } from '../../lib/asks'
import { useStore } from '../../lib/client/react'
import { dismissCard, showCard } from '../../lib/onboarding'
import { PhraseSettings } from '../backup_phrase/phrase_settings'
import { Button } from '../controls'
import { Surface, Row } from '../layout'
import { Loaded, useAccountRequest } from '../loaded'
import { SignInLinks } from '../sso/sign_in_methods'

function OfferPhrase() {
  const [saved, setSaved] = useState(false)
  const status = useAccountRequest(() => ask.call(ops.recovery_status, {}), [])
  if (saved) return <p role="status">Backup phrase saved</p>
  return (
    <Loaded load={status} what="your backup phrase" skeleton={null}>
      {s =>
        !s.set && (
          <SignInLinks>
            {links => (
              <PhraseSettings
                links={links ?? []}
                label="Add a backup phrase"
                onSaved={() => setSaved(true)}
              />
            )}
          </SignInLinks>
        )
      }
    </Loaded>
  )
}

export function TourCard() {
  const offer = useStore(
    s =>
      !!s.me &&
      s.settingsLoaded &&
      s.settings.onboarding &&
      !!showCard(s.tour, s.guest, false, s.settings.backup_phrase)
  )
  const phrase = useStore(
    s => s.settings.backup_phrase && s.me?.password_temporary?.change !== 'required'
  )
  const start = useStore(s => s.showTour)
  const save = useStore(s => s.setTour)
  if (!offer) return null
  return (
    <Surface pad="lg" gap="md" as="section" aria-label="Getting started">
      <p className="font-medium">Getting started with RChat</p>
      <Row gap="md" wrap>
        <Button variant="filled" onClick={start}>
          Take the tour
        </Button>
        {phrase && <OfferPhrase />}
        <Button onClick={() => save(dismissCard())}>Dismiss</Button>
      </Row>
    </Surface>
  )
}
