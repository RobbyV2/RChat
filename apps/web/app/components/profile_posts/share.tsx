'use client'

import { useId, useState } from 'react'
import { Copy, ExternalLink, Share2, X } from 'lucide-react'
import { useAccount, useStore } from '../../lib/client/react'
import { copyText } from '../../lib/clipboard'
import { profilePostPath } from '../../lib/profile_posts/links'
import type { Post, PostSource } from '../../lib/profile_posts/model'
import {
  hasPublicOrigin,
  reviewPostShare,
  shareCandidate,
  type PostShare,
} from '../../lib/profile_posts/share'
import { useSocialAccess } from '../../lib/profile_posts/social_access'
import { Button, IconButton, TextField } from '../controls'
import { Row, Stack } from '../layout'
import { Refreshed, useAccountWork, useAction } from '../loaded'
import { FieldError, TopDialog } from '../ui'

type Target = { source: PostSource; post: Post }
type Actions = { copy: () => void; close: () => void }

export function PostLink({ source, post, shown }: Target & { shown: boolean }) {
  const account = useAccount()
  const copy = account.lifetime.inSession(() => {
    const path = profilePostPath({ kind: source.kind, author: post.author, id: post.id })
    void copyText(account.shareOrigin + path, 'Post link copied', account)
  })
  return shown &&
    source.kind === 'hosted' &&
    post.audience === 'public' &&
    hasPublicOrigin(account) ? (
    <HostedLink source={source} post={post} copy={copy} />
  ) : (
    <IconButton icon={Copy} label="Copy post link" onClick={copy} />
  )
}

function HostedLink(props: Target & { copy: () => void }) {
  const policy = useSocialAccess()
  const candidate = useStore(s => shareCandidate(s, policy, props.source, props.post))
  return candidate ? (
    <ShareButton {...props} />
  ) : (
    <IconButton icon={Copy} label="Copy post link" onClick={props.copy} />
  )
}

function ShareButton({ source, post, copy }: Target & { copy: () => void }) {
  const session = useAccount().lifetime.sessionMark()
  const [selected, select] = useState<(Target & { session: AbortSignal }) | null>(null)
  return (
    <>
      <IconButton
        icon={Share2}
        label="Share post"
        tooltip="Share post or copy link"
        aria-haspopup="dialog"
        onClick={() => select({ source, post, session })}
      />
      {selected?.post === post && selected.source === source && selected.session === session && (
        <ShareDialog source={source} post={post} copy={copy} close={() => select(null)} />
      )}
    </>
  )
}

function ShareDialog({ source, post, ...actions }: Target & Actions) {
  const [load, check] = useAccountWork(
    (account, signal) => reviewPostShare(account, source, post, signal),
    [source, post]
  )
  return (
    <Refreshed load={load} known={null} what="guest access">
      {share => (
        <ShareSheet
          {...actions}
          share={share}
          checking={load.status === 'loading'}
          retry={check.retry}
        />
      )}
    </Refreshed>
  )
}

export function ShareSheet({
  copy,
  close,
  share,
  checking,
  retry,
}: Actions & { share: PostShare; checking: boolean; retry: () => void }) {
  const title = useId()
  const linkId = useId()
  const hint = useId()
  const [input, type] = useState('')
  const action = useAction()
  const draft = share?.draft(input)
  const native = share?.native
  const recheck = () => {
    action.fail('Guest access was checked again. Choose where to share to continue.')
    retry()
  }
  const send = async () => {
    if (!native) return
    const result = await native()
    if (result === null) recheck()
    if (result === 'shared') close()
    if (result === 'failed') action.fail('Sharing failed. Try Copy link.')
  }
  const open = async () => {
    if (!draft) return
    if (await draft.open()) close()
    else recheck()
  }
  return (
    <TopDialog labelledBy={title} backdrop onCancel={close}>
      <Stack gap="md">
        <Row gap="sm" justify="between">
          <h2 id={title} className="text-lg font-medium">
            Share post
          </h2>
          <IconButton icon={X} label="Close" onClick={close} />
        </Row>
        {share && (
          <p id={linkId} dir="ltr" className="text-sm wrap-anywhere select-all">
            {share.link}
          </p>
        )}
        <Row gap="sm" wrap>
          <Button
            icon={Copy}
            variant="tonal"
            onClick={() => {
              copy()
              close()
            }}
          >
            Copy link
          </Button>
          {native && (
            <Button
              icon={Share2}
              variant="filled"
              aria-describedby={linkId}
              busy={action.busy}
              onClick={() =>
                void action.run(send, { text: () => 'Sharing failed. Try Copy link.' })
              }
            >
              Share via an app
            </Button>
          )}
        </Row>
        {!share ? (
          <p role="status" className="text-sm text-on-surface-variant">
            {checking
              ? 'Checking guest access…'
              : 'Guest access couldn’t be confirmed. Only people with access can open the link.'}
          </p>
        ) : (
          <>
            <p className="text-sm text-on-surface-variant">
              You can paste the link into Matrix, XMPP or another chat.
            </p>
            <Stack gap="xs">
              <TextField
                label="Mastodon or compatible server"
                placeholder="mastodon.social"
                value={input}
                dir="ltr"
                inputMode="url"
                maxLength={262}
                autoCapitalize="none"
                autoComplete="off"
                spellCheck={false}
                aria-describedby={hint}
                onChange={event => type(event.target.value)}
              />
              <p id={hint} className="text-sm wrap-anywhere text-on-surface-variant">
                {draft ? (
                  <>
                    Opening a draft sends only this link to <bdi>{draft.server}</bdi>. Review it
                    there before posting.
                  </>
                ) : (
                  'Enter the public domain of a server you trust, without a path or port.'
                )}
              </p>
              <Button
                icon={ExternalLink}
                variant="tonal"
                aria-describedby={linkId + ' ' + hint}
                disabled={!draft || action.busy}
                onClick={() =>
                  void action.run(open, { text: () => 'Couldn’t open the draft. Try Copy link.' })
                }
              >
                Open draft
              </Button>
            </Stack>
            <FieldError message={action.error} />
          </>
        )}
      </Stack>
    </TopDialog>
  )
}
