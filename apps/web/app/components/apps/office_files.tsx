'use client'

import { Download, Upload } from 'lucide-react'
import { useState } from 'react'
import { MAX_TEXT } from '../../lib/apps/office'
import { useAccount } from '../../lib/client/react'
import { sharing } from '../../lib/platform'
import { Button } from '../controls'
import { Row, Stack } from '../layout'
import { useAction } from '../loaded'
import { FieldError, Note } from '../ui'

const formats = {
  CSV: ['sheet.csv', 'text/csv', '.csv'],
  Markdown: ['document.md', 'text/markdown', '.md,.markdown,.txt'],
  text: ['document.txt', 'text/plain', '.txt,.md'],
} as const

// Stage imports until the person explicitly applies them. A late file read
// never calls an old onChange closure or overwrites other edits in the form.
export function OfficeFiles({
  format,
  read,
  apply,
}: {
  format: keyof typeof formats
  read: () => string
  apply?: (text: string) => void
}) {
  const account = useAccount()
  const action = useAction()
  const [pending, setPending] = useState<string | null>(null)
  const [file, mime, accept] = formats[format]

  const open = () => {
    const stage = account.lifetime.inSession((text: string) => setPending(text))
    void action.run(
      async () => {
        const blob = await sharing(account).openBlob(accept)
        if (!blob) return
        if (blob.size > MAX_TEXT) throw new Error('Choose a file up to 16 MiB.')
        try {
          const text = new TextDecoder('utf-8', { fatal: true }).decode(await blob.arrayBuffer())
          if (text.includes('\0')) throw new Error()
          stage(text)
        } catch {
          throw new Error('Choose a UTF-8 text file.')
        }
      },
      { guard: account.lifetime.inSession }
    )
  }

  return (
    <Stack gap="xs">
      {format === 'CSV' && <Note>CSV keeps values only. Formulas and formatting are lost.</Note>}
      <Row gap="xs" wrap>
        {apply && pending === null && (
          <Button icon={Upload} busy={action.busy} onClick={open}>
            Import {format}
          </Button>
        )}
        <Button
          icon={Download}
          disabled={action.busy}
          onClick={() =>
            void action.run(() => {
              if (!sharing(account).saveFile(file, read(), mime + ';charset=utf-8'))
                throw new Error('Could not save the file on this device.')
            })
          }
        >
          Export {format}
        </Button>
      </Row>
      {apply && pending !== null && (
        <>
          <Note>The imported content must fit the record’s size limit.</Note>
          <Row gap="xs" wrap>
            <Note>{pending.length.toLocaleString()} characters</Note>
            <Button
              variant="tonal"
              onClick={() =>
                void action.run(() => {
                  apply(pending)
                  setPending(null)
                })
              }
            >
              {format === 'CSV' ? 'Add as new sheet' : 'Replace document'}
            </Button>
            <Button
              onClick={() => {
                setPending(null)
                action.fail(null)
              }}
            >
              Cancel
            </Button>
          </Row>
        </>
      )}
      <FieldError message={action.error} />
    </Stack>
  )
}
