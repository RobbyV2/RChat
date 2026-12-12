import type { Me } from '../../types'

// A local browser fixture. No credentials, account switch or network hydration.
export const reader: Me = {
  username: 'reader',
  display_name: 'Reader',
  avatar_kind: 'color',
  avatar_color: null,
  avatar_image: null,
  banner_color: null,
  bio: null,
  is_site_admin: false,
  appear_offline: false,
  password_kind: 'text',
  servers: [],
  servers_more: false,
  servers_cursor: null,
  dms: [],
  dms_more: false,
  dms_cursor: null,
  can_create_servers: false,
  delete_at: null,
  has_password: false,
  password_temporary: null,
}
