'use client'

import { useId, useState } from 'react'
import { useStore } from '../../lib/store'
import { PageRow } from '../settings_page'
import { SettingRow } from '../settings_fields'
import { Button, TextField } from '../controls'
import { Row } from '../layout'

export function DangerSection() {
  const adminDeleteMessage = useStore(s => s.adminDeleteMessage)
  const [id, setId] = useState('')
  const field = useId()
  return (
    <PageRow id="delete_message">
      <SettingRow
        title="Message ID"
        line={
          <span id={`${field}-warning`}>
            Deleting this message removes it for everyone. This cannot be undone.
          </span>
        }
        htmlFor={field}
        control={
          <Row
            as="form"
            gap="sm"
            wrap
            onSubmit={e => {
              e.preventDefault()
              const n = Number(id.trim())
              if (Number.isInteger(n) && n > 0) void adminDeleteMessage(n).then(() => setId(''))
            }}
          >
            <TextField
              basis={28}
              value={id}
              onChange={e => setId(e.target.value)}
              inputMode="numeric"
              id={field}
              aria-describedby={`${field}-warning`}
              named="outside"
            />
            <Button type="submit" variant="danger">
              Delete message
            </Button>
          </Row>
        }
      />
    </PageRow>
  )
}
