'use client'
import { useId, useMemo, useState, type ReactNode } from 'react'
import { Mail, MessageCircle } from 'lucide-react'
import { ask, asked, ops } from '../../lib/asks'
import { useAccount, useStore } from '../../lib/client/react'
import { canOpenLetters, localLetterRecipient, openLetters } from '../../lib/letters/navigation'
import { useLive } from '../../lib/place/react'
import { hostedPosts } from '../../lib/profile_posts/hosted'
import { socialAccess } from '../../lib/profile_posts/social_access'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { Loaded, useAccountSource } from '../loaded'
import { Follow } from '../profile_posts/browse'

function FollowAuthor({ username, server }: { username: string; server: string | null }) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const source = useMemo(() => hostedPosts(account, server), [account, server, session])
  const revision = useLive(source.revision)
  // This read uses the same privacy-checked page as Posts. Keep only the
  // follow flag and never request the member's media here.
  const [load, status] = useAccountSource(
    signal =>
      asked(
        ask.call(ops.profile_posts_list, {
          path: { username },
          query: { server, limit: 1 },
          signal,
        }),
        page => page.following
      ),
    [username, server, revision]
  )
  return (
    <Loaded load={load} skeleton={null} what="follow status">
      {following => (
        <Follow
          source={source}
          author={username}
          following={following}
          visible={name => {
            const s = account.store.getState()
            const access = socialAccess(account).get()
            return (
              !!access?.profile_posts &&
              access.post_follows &&
              !s.guest &&
              !s.blocked[name] &&
              !session.aborted &&
              source.viewer === s.me?.username
            )
          }}
          changed={() => {
            if (source.revision.get() === revision) status.refresh()
          }}
        />
      )}
    </Loaded>
  )
}

export function ContactActions({
  username,
  server,
  follow,
  local,
  blocked,
  close,
  children,
}: {
  username: string
  server: string | null
  follow: boolean
  local: boolean
  blocked: string | null
  close: () => void
  children: ReactNode
}) {
  const account = useAccount()
  const session = account.lifetime.sessionMark()
  const [expanded, expand] = useState(false)
  const id = useId()
  const mail = useStore(s => !!s.token && s.settingsLoaded && !s.policyPending && canOpenLetters(s))
  const recipient = local && mail ? localLetterRecipient(account, username) : null
  return (
    <Stack gap="xs">
      <Row role="group" aria-label="Contact" gap="xs" align="stretch" wrap>
        {follow && local && <FollowAuthor username={username} server={server} />}
        <Button
          variant={expanded && !blocked ? 'filled' : 'tonal'}
          icon={MessageCircle}
          aria-expanded={!blocked && expanded}
          aria-controls={expanded ? id : undefined}
          disabled={!!blocked}
          aria-describedby={blocked ? id : undefined}
          onClick={() => expand(!expanded)}
          place="max-w-full"
        >
          Message
        </Button>
        {recipient && (
          <Button
            variant="tonal"
            icon={Mail}
            place="max-w-full"
            onClick={() => {
              if (session.aborted || localLetterRecipient(account, username) !== recipient) return
              close()
              openLetters(account, true, recipient)
            }}
          >
            Write letter
          </Button>
        )}
      </Row>
      {blocked ? (
        <p id={id} role="status" className="text-sm text-on-surface-variant">
          {blocked}
        </p>
      ) : (
        expanded && (
          <div id={id} className="min-w-0">
            {children}
          </div>
        )
      )}
    </Stack>
  )
}
