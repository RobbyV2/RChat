// Emojis that differ only in presentation selectors (`❤` / `❤️`) are one reaction; the server
// stores the fully-qualified form.
export const emojiKey = (e: string) => e.replace(/\uFE0F/g, '')

export const sameEmoji = (a: string, b: string) => a === b || emojiKey(a) === emojiKey(b)
