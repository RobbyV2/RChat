import { test, expect } from 'bun:test'
import { create } from '@bufbuild/protobuf'
import { renderToStaticMarkup } from 'react-dom/server'
import { LetterComposer } from '../../components/letters/letter_composer'
import { SealedActions } from '../../components/letters/sealed'
import { AccountProvider } from '../client/react'
import { LetterCoreSchema, SealedContentSchema } from '../fed/gen/rchat/fed/v1/letters_pb'
import { LetterMailbox } from '../letters/mailbox'
import { encryptedFiles } from '../letters/seal_files'
import { sealedMail } from '../letters/sealed_mail'
import { testAccount } from './test_account'

test('sealed forwards keep files opt-in, skip draft storage and hide request snapshots', async () => {
  const home = 'https://a.test'
  const account = testAccount('bob', home)
  const mail = sealedMail(account, 'bob')
  const mailbox = new LetterMailbox()
  const letter = mailbox.send('alice@a.test', {
    subject: 'Private subject',
    body: 'Body',
    to: ['bob@a.test'],
    cc: [],
    bcc: ['carol@a.test'],
  })
  const node = mailbox.view('bob@a.test', letter.cid)!.nodes[0]
  const [file] = await encryptedFiles([new File(['private'], 'attachment.txt')], true)
  node.opened = {
    id: node.id,
    raw: new Uint8Array(),
    key: new Uint8Array(32),
    core: create(LetterCoreSchema, { files: [file.meta] }),
    content: create(SealedContentSchema, { files: [file.secret] }),
    forwarded: {
      author: 'eve@a.test',
      subject: 'Snapshot subject',
      body: 'Snapshot body',
      files: [file.secret],
      metas: [file.meta],
    },
  }
  const forbidden = () => {
    throw new Error('Opened the plain draft store')
  }
  const composer = renderToStaticMarkup(
    <AccountProvider session={account}>
      <LetterComposer
        account="bob"
        home={home}
        draftId="forward"
        storage={{ getItem: forbidden, setItem: forbidden, removeItem: forbidden }}
        mail={mail}
        forward={node}
        onSend={async () => {}}
      />
    </AccountProvider>
  )
  expect(composer).toContain('Include files from the selected message')
  expect(composer).toContain('Review encryption')
  expect(composer).toContain('aria-label="Record voice message"')
  expect(composer).not.toContain('checked=""')
  expect(composer).not.toContain('Switch to plain letter')
  expect(composer).not.toContain('carol@a.test')
  const actions = (request: boolean) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <SealedActions node={{ ...node, request }} mail={mail} />
      </AccountProvider>
    )
  const preview = actions(true)
  expect(preview).not.toContain('Snapshot body')
  expect(preview).not.toContain('attachment.txt')
  const accepted = actions(false)
  expect(accepted).toContain('Forwarded by')
  expect(accepted).toContain('Written by')
  expect(accepted).toContain('Snapshot body')
  expect(accepted).toContain('attachment.txt')
})
