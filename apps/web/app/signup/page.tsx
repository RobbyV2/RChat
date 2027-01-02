'use client'

import { useEffect, useState } from 'react'
import { useRouter } from 'next/navigation'
import { AddInstanceFlow } from '../components/add_instance'
import { PublicDocsLink } from '../components/docs_entry'
import { Row, Surface } from '../components/layout'
import { SlowCheckDialog } from '../components/trust/slow_confirm'
import { accountPath } from '../lib/view'
import { client } from '../lib/client/client'
import { routeOwnerFor } from '../lib/client/account_paths'
import { codeFromLink } from '../lib/registration'

// Always start a fresh sign-in against the host of this link, even when a
// different instance is currently selected. The code lives only on this page.
export default function SignupPage() {
  const router = useRouter()
  const [link, setLink] = useState<{ origin: string; code: string } | null>(null)
  useEffect(() => {
    const { pathname, hash, origin } = window.location
    const code = codeFromLink(pathname + hash) ?? ''
    window.history.replaceState(window.history.state, '', pathname)
    setLink(current => current ?? { origin, code })
  }, [])
  return (
    <Surface
      as="main"
      tone="plain"
      pad="md"
      safe="all"
      place="min-h-app w-full max-w-lg mx-auto"
      gap="lg"
    >
      <SlowCheckDialog />
      <Surface tone="low" pad="lg" gap="lg">
        <Row gap="sm" justify="between" wrap>
          <h1 className="text-xl font-semibold">Create an account</h1>
          <PublicDocsLink />
        </Row>
        {link && (
          <AddInstanceFlow
            linkTarget
            initialOrigin={link.origin}
            initialCode={link.code}
            onCancel={() => router.replace('/login/')}
            onDone={account => {
              if (client.show(account, 'none'))
                router.replace(accountPath('/', routeOwnerFor(account)))
            }}
          />
        )}
      </Surface>
    </Surface>
  )
}
