'use client'

import { useState } from 'react'
import { Stack } from './layout'
import { SettingSwitch } from './settings_fields'
import { FieldError } from './ui'

export function AnnouncementSettings({
  announcement,
  autoPublish,
  peer,
  change,
}: {
  announcement: boolean
  autoPublish: boolean
  peer: boolean
  change: (values: { announcement?: boolean; autoPublish?: boolean }) => Promise<string | null>
}) {
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const save = async (values: Parameters<typeof change>[0]) => {
    setSaving(true)
    try {
      setError(await change(values))
    } finally {
      setSaving(false)
    }
  }
  return (
    <Stack gap="2xs">
      <h3 className="text-sm font-medium">Following</h3>
      <SettingSwitch
        label="Announcement channel"
        hint={
          peer
            ? "People can follow it into their own servers. Copies show this server's name, the channel's name and who posted. Every member's device holds the list of servers that follow it."
            : "People can follow it into their own servers. Copies show this server's name, the channel's name and who posted."
        }
        value={announcement}
        disabled={saving}
        onChange={on => void save({ announcement: on })}
      />
      {announcement && (
        <SettingSwitch
          label="Publish every message"
          hint="New messages reach followers without a Publish step."
          value={autoPublish}
          disabled={saving}
          onChange={on => void save({ autoPublish: on })}
        />
      )}
      <FieldError message={error} />
    </Stack>
  )
}
