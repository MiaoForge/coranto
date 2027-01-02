export const INBOX_PAGE_SIZE = 50;

export function appendDraftNote(existing: string, note: string): string {
  const trimmedNote = note.trim();
  if (!trimmedNote || existing.includes(trimmedNote)) {
    return existing;
  }
  const trimmedExisting = existing.trimEnd();
  return trimmedExisting.length > 0
    ? `${trimmedExisting}\n\n${trimmedNote}`
    : trimmedNote;
}
