'use client'
import { Banner, BannerAction } from '../banner'
import { useP2p, useP2pApp, withP2pIdentity } from '../../lib/client/p2p_react'
import { displayName } from '../../lib/p2p/contacts'
import { p2pName } from '../../lib/names'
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
    <Banner
      tone="neutral"
      data={{ 'data-p2p-sas-request': '' }}
      actor={<PeerActorTag />}
      actions={
        <>
          <BannerAction
            onClick={() => p2p.openDialog({ kind: 'verify', ik: sas.ik, tab: 'emoji' })}
          >
            Compare emoji
          </BannerAction>
          <BannerAction onClick={p2p.sasCancel}>Not now</BannerAction>
        </>
      }
    >
      <Name of={p2pName(displayName(contact))} /> wants to verify with you
    </Banner>
  )
}

export const SasRequest = withP2pIdentity(SasRequestBody)
