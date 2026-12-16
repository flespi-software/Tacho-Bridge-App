// Parser of the bundled CHANGELOG.md for the Changelog dialog. Pure, so the
// handful of markdown rules the dialog relies on are unit tested.

/** One line of a release: a list entry or a plain line (a group header). */
export interface ChangelogLine {
  text: string
  /** A `- ` list entry; the dialog draws its own bullet dot. */
  bullet: boolean
}

/** One release: its `### ` heading and the non-empty lines under it. */
export interface ChangelogSection {
  title: string
  lines: ChangelogLine[]
}

/**
 * Splits the changelog into releases, newest first. Only `### ` headings
 * start a release; lines before the first one (the file title) and blank
 * lines are dropped.
 */
export function parseChangelog(text: string): ChangelogSection[] {
  const sections: ChangelogSection[] = []
  for (const rawLine of text.split('\n')) {
    const line = rawLine.trimEnd()
    if (line.startsWith('### ')) {
      sections.push({ title: line.slice(4), lines: [] })
    } else if (sections.length > 0 && line.trim().length > 0) {
      // `- ` is markdown list syntax; the dialog draws its own bullet dot.
      sections[sections.length - 1]!.lines.push({
        text: line.replace(/^-\s+/, ''),
        bullet: /^-\s/.test(line),
      })
    }
  }
  // The file is oldest-first; the dialog shows the newest release on top.
  return sections.reverse()
}
