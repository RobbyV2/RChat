// The same control carries both its accessible name and its hover description.
export const controlHasTip = (html: string, label: string, tip = label) =>
  (html.match(/<(?:button|a)\b[^>]*>/g) ?? []).some(
    tag =>
      tag.includes(` aria-label="${label}"`) &&
      tag.includes(` data-tooltip="${tip}"`) &&
      !tag.includes(' title=')
  )

// A section's controls must reserve space on touch. Scope by the section contract so a
// change to the settings column width cannot silently remove the markup under test.
export const smallSectionControls = (page: string) => {
  const start = page.indexOf('data-section-body=')
  if (start < 0) throw new Error('No settings section to measure')
  const controls =
    page
      .slice(start)
      .match(
        /<button\b[^>]*>|<label\b[^>]*>\s*(?:<span[^>]*>\s*)?<input[^>]*type="(?:checkbox|radio)"/g
      ) ?? []
  return controls.filter(tag => !/\b(?:app-target|h-11|size-11)\b/.test(tag))
}
