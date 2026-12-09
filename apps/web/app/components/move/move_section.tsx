'use client'

import { useStore } from '../../lib/store'
import { Button } from '../controls'
import { SettingRow } from '../settings_fields'

// The settings row that opens a move: from a signed-in device it starts as the old one.
export function MoveSection() {
  const openDialog = useStore(s => s.openDialog)
  const signedIn = useStore(s => s.me !== null)
  const off = useStore(s => s.settings.device_move === false)
  return (
    <SettingRow
      title="Move to another device"
      line="Bring your accounts, settings and P2P identities to a new device. Both devices show numbers to compare first."
      notes={
        off
          ? 'This site has moves turned off. Accounts on other sites can still move, and a file works everywhere.'
          : undefined
      }
      control={
        <Button
          variant="tonal"
          onClick={() => openDialog({ kind: 'move', role: signedIn ? 'old' : undefined })}
        >
          Start
        </Button>
      }
    />
  )
}
