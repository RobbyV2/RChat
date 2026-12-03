// What the app says about a server's guard rules, on a server of this instance (a send the
// server refused) and on a P2P server (a send the rules match, a message a reader hides).

export const BLOCKED = 'Blocked by a server rule'

// The line of a refused send: the refusal, then the rule's own message when it has one.
export const blockedText = (ruleMessage: string | null | undefined) => {
  const rule = ruleMessage?.trim()
  return rule ? `${BLOCKED}: ${rule}` : BLOCKED
}

export const MATCHES_TITLE = 'Matches a Server Rule'
export const MATCHES = 'This matches a server rule. Send anyway?'
export const SEND_ANYWAY = 'Send anyway'

export const HIDDEN = "Hidden by this server's rules."
export const SHOW = 'Show'

export const HIDE_FLAGGED = "Also hide what this server's rules flag"
export const HIDE_FLAGGED_NOTE =
  'Messages these rules match stay hidden on this device until you show them. Nothing changes for anyone else.'
export const HIDE_FLAGGED_OFFER = 'This server has rules that flag messages. Hide what they flag?'
export const HIDE_FLAGGED_ON = 'Turn on'
export const HIDE_FLAGGED_NOT_NOW = 'Not now'
