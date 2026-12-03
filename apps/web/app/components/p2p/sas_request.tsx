'use client'
import { useP2p, useP2pApp, withP2pIdentity } from '../../lib/client/p2p_react'
import { displayName } from '../../lib/p2p/contacts'
import { p2pName } from '../../lib/names'
import { bannerLook } from '../../lib/controls'
import { LinkButton } from '../controls'
import { Row } from '../layout'
import { Name } from '../name'
import { PeerActorTag } from '../view_actor'

// A contact asked to compare emoji.
function SasRequestBody() {
  const { p2p } = useP2pApp()!
  const sas = useP2p(s => (s.sas?.state === 'incoming' ? s.sas : null))
  const contact = useP2p(s => (sas ? s.contacts.find(c => c.ik === sas.ik) : undefined))
  const covered = useP2p(s => s.dialog !== null)
  if (!sas || !contact || covered) return null
  return (
    <div
      role="status"
      data-p2p-sas-request
      className={`${bannerLook} bg-secondary-container text-on-secondary-container`}
    >
      <Row gap="md" lineGap="2xs" wrap justify="center">
        <PeerActorTag />
        <span className="min-w-0">
          <Name of={p2pName(displayName(contact))} /> wants to verify with you
        </span>
        <LinkButton
          onClick={() => p2p.openDialog({ kind: 'verify', ik: sas.ik, tab: 'emoji' })}
          tone="inherit"
          underlined
        >
          Compare emoji
        </LinkButton>
        <LinkButton onClick={p2p.sasCancel} tone="inherit" underlined>
          Not now
        </LinkButton>
      </Row>
    </div>
  )
}

export const SasRequest = withP2pIdentity(SasRequestBody)
