'use client'

import { useEffect, useState } from 'react'
import {
  ArrowLeftRight,
  Cloud,
  FileDown,
  FileUp,
  Fingerprint,
  KeyRound,
  RefreshCw,
  Smartphone,
  TextSearch,
} from 'lucide-react'
import { useP2p, useP2pApp } from '../../lib/client/p2p_react'
import { useAccount, useStore } from '../../lib/client/react'
import { accountLabel, instanceAddress, p2pName } from '../../lib/names'
import { offersBackups } from '../../lib/p2p/backup'
import { PhraseWords } from '../backup_phrase/phrase_words'
import { PhraseExport, PhraseQr } from '../backup_phrase/phrase_qr'
import { useReveal } from '../backup_phrase/reveal'
import { P2pFileTransfer } from '../config_sync'
import { Button, ListRow } from '../controls'
import { ActionGrid, Row, Stack } from '../layout'
import { useAction } from '../loaded'
import { Name } from '../name'
import { CloseButton, FieldError, TopDialog } from '../ui'
import { BackupDialog } from './backups'
import { IdentityEnrollment } from './identity_enrollment'

export function P2pSetup() {
  const app = useP2pApp()
  if (!app) return null
  return (
    <ActionGrid label="Set up P2P">
      <Button
        icon={Fingerprint}
        variant="tonal"
        size="md"
        onClick={() => {
          app.owner.identities.show(app)
          app.p2p.openDialog({ kind: 'enable' })
        }}
      >
        Turn on P2P
      </Button>
      <TransferButton setup />
    </ActionGrid>
  )
}

export function TransferButton({
  setup = false,
  variant = 'tonal',
}: {
  setup?: boolean
  variant?: 'text' | 'tonal'
}) {
  const app = useP2pApp()
  if (!app) return null
  return (
    <Button
      icon={ArrowLeftRight}
      size={setup ? 'md' : 'sm'}
      variant={variant}
      onClick={() => {
        app.owner.identities.show(app)
        app.p2p.openDialog({ kind: 'transfer' })
      }}
    >
      Transfer P2P
    </Button>
  )
}

function ShowPhrase({ ik }: { ik: string }) {
  const app = useP2pApp()!
  const hidden = useReveal()
  const [words, reveal] = useState<string[] | null>(null)
  const [qr, showQr] = useState(false)
  const action = useAction()
  useEffect(() => {
    const clear = () => {
      if (document.hidden) reveal(null)
    }
    document.addEventListener('visibilitychange', clear)
    return () => document.removeEventListener('visibilitychange', clear)
  }, [])
  return (
    <Stack gap="md">
      <p className="text-sm">
        These 24 words are your private P2P key. Anyone with the words or QR code can act as you.
        Keep them offline and private.
      </p>
      {words ? (
        <>
          <PhraseWords words={words} />
          <Row gap="sm" wrap>
            <Button onClick={() => showQr(!qr)}>{qr ? 'Hide QR code' : 'Show QR code'}</Button>
            <Button onClick={() => reveal(null)}>Hide phrase</Button>
          </Row>
          {qr && <PhraseQr words={words} hidden={hidden.hidden} onShow={hidden.show} />}
          <PhraseExport words={words} kind="p2p" />
        </>
      ) : (
        <>
          <p className="text-sm">
            The phrase restores only this identity. To take contacts and history too, use a device
            move or an encrypted copy.
          </p>
          <Button
            variant="tonal"
            place="self-start"
            busy={action.busy}
            onClick={() =>
              void action.run(async () => {
                const result = await app.p2pTransfer.keyPhrase(ik)
                if (app.isCurrent() && !document.hidden) {
                  showQr(false)
                  reveal(result)
                }
              })
            }
          >
            Reveal 24 words
          </Button>
          <FieldError message={action.error} />
        </>
      )}
    </Stack>
  )
}

type Choice = 'export' | 'import' | 'show' | 'phrase' | 'site'

export function TransferDialog() {
  const app = useP2pApp()!
  const account = useAccount()
  const username = useStore(s => s.me?.username)
  const move = useStore(s => s.settings.device_move !== false)
  const site = useStore(offersBackups)
  const ik = useP2p(s => (s.movedAt === null ? s.ik : null))
  const name = useP2p(s => s.name)
  const [choice, select] = useState<Choice | null>(null)
  const back = () => select(null)
  const close = app.p2p.closeDialog
  if (!username) return null
  if (choice === 'site' && site) return <BackupDialog onBack={back} />
  return (
    <TopDialog label="Transfer P2P" wide backdrop onCancel={close}>
      <Stack gap="sm" look="wrap-anywhere">
        <Row gap="sm" justify="between">
          <h2 className="text-lg font-medium">Transfer P2P</h2>
          <CloseButton onClick={close} />
        </Row>
        <p className="text-sm text-on-surface-variant">
          {ik && <Name of={p2pName(name, true)} after=" · " />}
          <Name of={accountLabel(username)} />@<Name of={instanceAddress(account.conn.host)} />
        </p>
        {choice === 'phrase' ? (
          <IdentityEnrollment account={account} fromPhrase cancel={close} pad="none" />
        ) : choice === 'import' || (choice === 'export' && ik) ? (
          <P2pFileTransfer mode={choice} />
        ) : choice === 'show' && ik ? (
          <ShowPhrase key={ik} ik={ik} />
        ) : (
          <Stack gap="none">
            {move && (
              <ListRow
                icon={Smartphone}
                label="Move between devices"
                description="Pair two devices with a code."
                wrap
                chevron
                onClick={() => {
                  close()
                  account.store.getState().openDialog({ kind: 'move' })
                }}
              />
            )}
            <ListRow
              icon={RefreshCw}
              label="Sync config"
              description="Move settings with an optional P2P identity."
              wrap
              chevron
              onClick={() => {
                close()
                account.store.getState().openDialog({ kind: 'settings', section: 'sync' })
              }}
            />
            {ik && (
              <ListRow
                icon={FileDown}
                label="Export P2P file"
                description="Save this identity, contacts and history in an encrypted file."
                wrap
                chevron
                onClick={() => select('export')}
              />
            )}
            <ListRow
              icon={FileUp}
              label="Import P2P file"
              description="Open a .rchat file or paste a config string."
              wrap
              chevron
              onClick={() => select('import')}
            />
            {ik && (
              <ListRow
                icon={KeyRound}
                label="Show P2P phrase"
                description="Save the 24 words for this identity."
                wrap
                chevron
                onClick={() => select('show')}
              />
            )}
            <ListRow
              icon={TextSearch}
              label="Use P2P phrase"
              description="Restore an identity from 24 words or a QR code."
              wrap
              chevron
              onClick={() => select('phrase')}
            />
            {site && (
              <ListRow
                icon={Cloud}
                label="Site backups"
                description="Manage encrypted copies on this site."
                wrap
                chevron
                onClick={() => select('site')}
              />
            )}
          </Stack>
        )}
        {choice && choice !== 'phrase' && (
          <Button place="self-start" onClick={back}>
            Back
          </Button>
        )}
      </Stack>
    </TopDialog>
  )
}
