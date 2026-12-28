'use client'

import { useMemo } from 'react'
import { useStore } from '../../lib/client/react'
import { maskEphemeral } from '../../lib/profanity'
import { MaskedText } from '../ui'

export function useEphemeralText(text: string) {
  const filter = useStore(s => s.profanityReady)
  return useMemo(() => (filter ? maskEphemeral(text) : text), [text, filter])
}

export function EphemeralText({ text }: { text: string }) {
  const shown = useEphemeralText(text)
  return <MaskedText key={text} text={text} shown={shown} />
}
