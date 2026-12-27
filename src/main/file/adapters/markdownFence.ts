// Returns a backtick fence that can wrap `content` without being closed by a
// backtick run inside it. Content without a run of three or more backticks keeps
// the usual three-backtick fence.
export function getMarkdownCodeFence(content: string | undefined): string {
  let length = 3
  for (const [run] of (content ?? '').matchAll(/`+/g)) {
    length = Math.max(length, run.length + 1)
  }
  return '`'.repeat(length)
}
