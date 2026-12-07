'use client'

import { useEffect } from 'react'
import { useStore } from '../lib/store'
import { SeparatorForm } from './channel_separator'
import { useOwnServer } from './ui'

// A hosted server's separator form: a new one at the end of a list, or one to edit.
export function SeparatorDialog() {
  const dialog = useStore(s => (s.activeDialog?.kind === 'separator' ? s.activeDialog : null))
  const separator = useStore(s =>
    dialog?.id === undefined
      ? null
      : s.servers[dialog.server]?.separators?.find(x => x.id === dialog.id)
  )
  const closeDialog = useStore(s => s.closeDialog)
  const createSeparator = useStore(s => s.createSeparator)
  const editSeparator = useStore(s => s.editSeparator)
  const own = useOwnServer(dialog?.server)
  const gone = dialog !== null && separator === undefined
  useEffect(() => {
    if (gone) closeDialog()
  }, [gone, closeDialog])
  if (!dialog || separator === undefined) return null
  return (
    <SeparatorForm
      key={`${dialog.server}:${dialog.id ?? 'new'}`}
      editing={separator !== null}
      initial={separator ?? { label: '', style: 'dots' }}
      own={own}
      onClose={closeDialog}
      onSave={(label, style) =>
        void (separator
          ? editSeparator(separator.id, { label, style })
          : createSeparator(dialog.server, label, style, dialog.category ?? null))
      }
    />
  )
}
