// Old builds inserted a blank line between every ACP token during verification.
// Only repair unmistakable runs in prose for display. Keep the stored transcript intact.
export function restoreReviewParagraphs(text: string): string {
  const fence = text.search(/^[ \t]*(?:```|~~~)/m);
  const prose = fence < 0 ? text : text.slice(0, fence);
  const parts = prose.split("\n\n");
  const result: string[] = [];
  let fragments: string[] = [];
  function flush() {
    const fragmented = fragments.length >= 12 && fragments.includes(" ")
      && fragments.filter(s => /^\p{Script=Han}$/u.test(s)).length >= 4;
    if (fragmented) result.push(fragments.join(""));
    else result.push(...fragments);
    fragments = [];
  }
  for (const part of parts) {
    if (part.length > 0 && part.length <= 12 && !/[\r\n]|^\s*(?:[#>*+|~-]|\d+\.)/.test(part)) {
      fragments.push(part);
    } else {
      flush();
      result.push(part);
    }
  }
  flush();
  return result.join("\n\n") + text.slice(prose.length);
}
