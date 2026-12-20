'use client'
import { useEffect, useState } from 'react'
import { ClientConsent } from '../components/sso/client_consent'
import { LocalReturn } from './local_return'

export default function SsoPage() {
  const [fragment, setFragment] = useState<string | null>(null)
  useEffect(() => {
    setFragment(location.hash.slice(1))
  }, [])
  if (fragment === null) return null
  const params = new URLSearchParams(fragment)
  if (params.has('consent') || params.has('client_error'))
    return <ClientConsent fragment={fragment} />
  return <LocalReturn />
}
