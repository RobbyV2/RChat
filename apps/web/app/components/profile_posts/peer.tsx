'use client'

import { useMemo, useState, type ReactNode } from 'react'
import { NotebookText } from 'lucide-react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import type { P2pApp } from '../../lib/p2p/app/runtime'
import { isContact } from '../../lib/p2p/letters/store'
import type { PeerProfilePosts } from '../../lib/p2p/profile_posts/adapter'
import type { ProfilePostTarget } from '../../lib/profile_posts/links'
import { peerPosts } from '../../lib/profile_posts/peer'
import { Button } from '../controls'
import { Stack } from '../layout'
import { Dialog } from '../ui'
import { PostList } from './list'
import { NewsButton } from './news'
import { PeerAuthor, type OpenAuthor } from './post'
import { ProfileTabs, type ProfileSection } from './tabs'

interface PeerProps {
  initial?: ProfileSection
  target?: ProfilePostTarget
  contact?: string
  children?: ReactNode
  onClose: () => void
}

function ConnectedPosts({
  app,
  peer,
  viewer,
  contact,
  target,
  initial,
  onClose,
  children,
}: PeerProps & { app: P2pApp; peer: PeerProfilePosts; viewer: string }) {
  const contacts = useP2p(s => s.contacts)
  const source = useMemo(() => peerPosts(app, peer, viewer), [app, peer, viewer, contacts])
  const [profile, showProfile] = useState(false)
  const open: OpenAuthor = post => {
    if (post.author === viewer) return showProfile(true)
    if (!isContact(app.useP2p.getState().contacts.find(c => c.ik === post.author))) return
    onClose()
    app.p2p.openDialog({ kind: 'contact', ik: post.author })
  }
  if (target && !profile) return <PostList source={source} view={target} open={open} />
  const author = contact ?? viewer
  if (contact && !isContact(contacts.find(c => c.ik === contact))) return children
  return (
    <ProfileTabs
      author={author}
      name={<PeerAuthor ik={author} />}
      source={source}
      initial={initial ?? 'posts'}
      open={open}
    >
      {children}
    </ProfileTabs>
  )
}

export function PeerPostView(props: PeerProps) {
  const app = useP2pApp()
  const viewer = useP2p(s => s.me)
  const elsewhere = useP2p(s => s.elsewhere || s.reader)
  const moved = useP2p(s => s.movedAt !== null || s.movingAt !== null)
  const peer = useP2p(() => app?.p2p.profilePosts())
  if (props.children && (!app || elsewhere || moved || !viewer || !peer)) return props.children
  if (app && elsewhere)
    return (
      <Stack gap="sm">
        <p>P2P is running in another tab.</p>
        <Button onClick={() => app.p2p.useHere()}>Use here</Button>
      </Stack>
    )
  if (moved) return <p role="status">Open Posts on the device holding this P2P identity.</p>
  if (!app || !viewer || !peer) return <p role="status">Open your P2P identity to see its posts.</p>
  return (
    <ConnectedPosts
      key={app.localId + '/' + viewer}
      {...props}
      app={app}
      peer={peer}
      viewer={viewer}
    />
  )
}

export function PeerContactDialog({ ik, children }: { ik: string; children: ReactNode }) {
  const app = useP2pApp()!
  return (
    <Dialog title="P2P contact" onClose={app.p2p.closeDialog} full>
      <PeerPostView key={ik} contact={ik} initial="profile" onClose={app.p2p.closeDialog}>
        {children}
      </PeerPostView>
    </Dialog>
  )
}

export function PeerPostButtons() {
  const [initial, select] = useState<ProfileSection | null>(null)
  const close = () => select(null)
  return (
    <>
      <Button variant="tonal" icon={NotebookText} onClick={() => select('posts')}>
        My P2P posts
      </Button>
      <NewsButton peer />
      {initial && (
        <Dialog title="P2P profile" onClose={close} full>
          <PeerPostView initial={initial} onClose={close} />
        </Dialog>
      )}
    </>
  )
}
