import { GlobeLock, HardDrive, Network, ServerCog, Server } from 'lucide-react'
import type { SearchRow } from '../settings_search'

// Shared by the admin navigation and the palette. Opening a section never runs an
// operator action such as checking an address or renewing a signed card.
export const infrastructureSections = {
  domains: { label: 'Domains', icon: GlobeLock },
  placement: { label: 'Placement', icon: ServerCog },
  copies: { label: 'Copies', icon: Server },
  networks: { label: 'Networks', icon: Network },
  storage: { label: 'Storage', icon: HardDrive },
}

export type InfrastructureSection = keyof typeof infrastructureSections

export const infrastructureRows: (SearchRow & { section: InfrastructureSection })[] = [
  {
    section: 'domains',
    id: 'site_domains',
    label: 'Site domains',
    keywords: ['aliases', 'host', 'DNS', 'primary', 'SITE_DOMAINS', 'PUBLIC_URL'],
  },
  {
    section: 'placement',
    id: 'placement_groups',
    label: 'Placement groups',
    keywords: ['server', 'copies', 'tags', 'pool', 'RCHAT_TAGS', 'realtime stream'],
  },
  {
    section: 'copies',
    id: 'site_copies',
    label: 'Running copies',
    keywords: ['clusters', 'roles', 'connections', 'sockets', 'draining', 'RCHAT_COPY_ID'],
  },
  {
    section: 'networks',
    id: 'address_card',
    label: 'Signed instance address',
    keywords: ['card', 'renew', 'ArNS', 'signature', 'anchor', 'mesh', 'NET_CARD'],
  },
  {
    section: 'storage',
    id: 'storage_policy',
    label: 'File storage',
    keywords: ['placement', 'uploads', 'attachments', 'IPFS', 'Arweave'],
  },
]
