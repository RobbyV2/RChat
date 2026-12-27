// The site settings and branding as the client reads them.
import type {
  AddressPolicy,
  DmCreation,
  Link,
  ProfanityTargets,
  ProtectionScope,
  Registration,
  ServerCreation,
  ServerJoining,
} from './api/gen'
import type { ProfileChoices, ProfileLevel } from './profile_choice'

export type ProfanityTarget = keyof ProfanityTargets
type FedServerMode = 'off' | 'listed' | 'any'

export interface SiteSettings {
  profanity_filter: boolean
  profanity_targets: ProfanityTargets
  // File names and link paths read like message text. Absent on older servers: off.
  profanity_strict_file_names?: boolean
  asset_previews: boolean
  asset_uploads: boolean
  // A server that doesn't send it has P2P attachments on.
  p2p_attachments: boolean
  guests_enabled: boolean
  session_addresses?: AddressPolicy
  vanity_links?: boolean
  // Absent on servers before webhooks: off.
  outgoing_webhooks?: boolean
  // The feature switches; siteSettings fills them in for older servers.
  server_reports: boolean
  instance_reports: boolean
  widgets: boolean
  widget_chat: boolean
  guest_chat_enabled: boolean
  guest_voice_enabled: boolean
  widget_read_links: boolean
  widget_bridge: boolean
  e2ee: boolean
  e2ee_compliance: boolean
  backup_phrase: boolean
  oauth_provider?: boolean
  application_admin_scope?: boolean
  application_encrypted_access?: boolean
  application_metadata_documents?: boolean
  application_registration?: ServerCreation
  device_sign_in?: 'on' | 'not_admins' | 'off'
  proxy_apps?: 'admins' | 'off'
  personal_tokens?: boolean
  personal_tokens_never_expire?: boolean
  two_factor?: boolean
  two_factor_remember_days?: number
  protection_totp?: ProtectionScope
  protection_totp_grace_hours?: number
  protection_backup_phrase?: ProtectionScope
  protection_backup_phrase_grace_hours?: number
  p2p_backup: boolean
  // Members list P2P rooms in server search.
  p2p_listings: boolean
  display_names: boolean
  onboarding: boolean
  password_login: boolean
  sfu: boolean
  p2p: boolean
  client_other_instances: boolean
  server_profiles: boolean
  docs: boolean
  scheduled_messages: boolean
  bulk?: boolean
  interactive_docs: boolean
  // Who is in each server, their presence and mention suggestions.
  member_lists: boolean
  profile_pictures: boolean
  animated_profile_pictures: boolean
  // The GIF picker: searches and files go through the instance.
  gifs: boolean
  // Whether messages may include custom embed cards.
  custom_embeds: boolean
  threads: boolean
  dm_threads: boolean
  replies: boolean
  forwarding: boolean
  reactions: boolean
  pins: boolean
  polls: boolean
  mention_everyone: boolean
  edits: boolean
  typing: boolean
  video: boolean
  screen_share: boolean
  message_search: boolean
  registration: Registration
  // Days; 0 or absent: no cap.
  upload_expiry_max_days?: number
  // How people get into servers by themselves. Absent on older servers: everyone.
  server_joining?: ServerJoining
  // Older instances do not advertise the instance protocol or its services.
  fed?: boolean
  fed_allowlist?: boolean
  fed_invites?: boolean
  fed_profiles?: boolean
  fed_reports?: boolean
  fed_directory?: boolean
  fed_servers_in?: FedServerMode
  fed_servers_out?: FedServerMode
  fed_servers_hold?: FedServerMode
  // Whether server owners can make servers publicly readable. Absent on older servers: on.
  public_reading?: boolean
  // Who can create servers. `some` is a list only the site admin reads. Absent on older
  // servers: everyone.
  server_creation?: ServerCreation
  // Absent on older servers: on.
  server_search?: boolean
  // Who can start a direct conversation. Absent on older servers: everyone.
  dm_creation?: DmCreation
  // Absent on older servers: on.
  friend_requests?: boolean
  // Servers may ask people who join to agree to rules, answer questions or wait. Absent on
  // older servers, like the two below: off.
  server_onboarding?: boolean
  // Servers' automations run.
  automations?: boolean
  // Reminders the site holds for people.
  reminders?: boolean
  room_events?: boolean
  // Hosted social permissions. An older site's missing capabilities never
  // authorize a post or remote publication. Personal choices are separate.
  profile_posts?: boolean
  guest_posts?: boolean
  public_posts?: boolean
  post_media?: boolean
  post_rss?: boolean
  post_follows?: boolean
  post_replies?: boolean
  post_boosts?: boolean
  post_favorites?: boolean
  social_feed?: boolean
  social_ranking?: boolean
  recommendations?: boolean
  activitypub?: boolean
  post_video?: boolean
  post_audio?: boolean
  post_tags?: boolean
  post_search?: boolean
  post_polls?: boolean
  post_notices?: boolean
  post_bookmarks?: boolean
  workspace_apps?: boolean
  app_links?: boolean
  apps_remote?: boolean
  // The app's fun effects. Absent on older servers: on.
  fun_effects?: boolean
  device_move?: boolean
  // Whether the API asks for a proof-of-work trust token. Absent on older servers: off.
  pow?: boolean
  // Who solves for the API while `pow` is on. Absent on older servers: both.
  pow_who?: 'both' | 'guests' | 'accounts' | 'none'
  // Whether sign-in, sign-up and recovery need a sign-in token. Absent on older servers: on.
  pow_signin?: boolean
  // Whether browsers solve before the site's pages load. Absent on older servers: off.
  pow_pages?: boolean
  calls?: boolean
  incoming_webhooks?: boolean
  // The default servers anyone can read, where guests start.
  guest_servers?: string[]
  // The site requires encrypted storage, also of what the app stores of P2P rooms and DMs on
  // this device. Absent on older servers: off.
  encryption_required?: boolean
  // Whether encrypted storage can be turned on here. Absent on older servers.
  encryption_ready?: 'ready' | 'first_need' | 'keys' | 'updating'
  // The compliance service's public key while one runs; null otherwise and on older servers.
  e2ee_compliance_key: string | null
  // Whether the server every instance starts with is still there. Absent on older servers:
  // kept.
  builtin_server?: 'kept' | 'removed'
  // Who can see profiles. Absent on servers before it, which have no profile choice.
  profile_visibility?: ProfileLevel
  // What accounts may choose for their own profile; siteSettings fills it in once the level
  // is there.
  profile_choices?: ProfileChoices
  // What an account that signed in with a temporary password must do. Absent on older
  // servers, which issue none.
  password_change?: PasswordChangeMode
  // Hours a new temporary password signs in for; 0: no expiry.
  temp_password_hours?: number
}

// required: the session can only choose a password. encouraged: it is asked to.
export type PasswordChangeMode = 'required' | 'encouraged'

export type SiteSettingsPatch = Partial<
  Omit<SiteSettings, 'profanity_targets' | 'e2ee_compliance_key'>
> & {
  profanity_targets?: Partial<ProfanityTargets>
  // Lists only the site admin reads, in the config view: who "some" means for creating
  // servers (usernames and server:role entries), and the servers new accounts join.
  application_registrants?: string[]
  server_creators?: string[]
  vanity_codes_blocked?: string[]
  default_servers?: string[]
  // The brand, which everyone reads in `Brand`.
  instance_name?: string
  app_name?: string
  app_short_name?: string
  brand_about?: string
  brand_links?: BrandLink[]
  login_note?: string
  instance_suggestions?: InstanceSuggestions
}

export type BrandLink = Link

export interface InstanceSuggestion {
  url: string
  label: string
}

// `add`: after the list the app was built with. `replace`: instead of it.
export interface InstanceSuggestions {
  mode: 'add' | 'replace'
  list: InstanceSuggestion[]
}

export type BrandAsset = 'logo' | 'mark-32' | 'mark-180' | 'mark-192' | 'mark-512' | 'mark-maskable'
