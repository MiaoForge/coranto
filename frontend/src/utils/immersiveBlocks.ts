export type ImmersiveBlock =
  | { kind: "code"; raw: string }
  | { kind: "passthrough"; raw: string }
  | {
      kind: "heading" | "list_item" | "quote" | "paragraph";
      raw: string;
      /** Text sent to the translator (stripped of leading list bullet/heading hashes for cleaner alignment). */
      translatableText: string;
      segmentId: number;
      /** For list items, the original indentation level in spaces. */
      indent?: number;
      /** For headings, the heading level (1-6). */
      headingLevel?: number;
    };

const FENCE_RE = /^(\s*)(`{3,}|~{3,})/;
const HEADING_RE = /^(\s{0,3})(#{1,6})\s+(.+?)\s*#*$/;
const LIST_ITEM_RE = /^(\s*)([-*+]|\d+[.)])\s+(.*)$/;
const HR_RE = /^\s{0,3}([-*_])(\s*\1){2,}\s*$/;

/**
 * Splits a Markdown or plain-text mailing list body into ordered blocks so
 * fenced code blocks are never translated or duplicated while headings, list
 * items, quotes, and prose paragraphs receive aligned inline translations.
 */
export function parseImmersiveBlocks(
  source: string,
  markdown: boolean,
): ImmersiveBlock[] {
  const lines = source.replace(/\r\n/g, "\n").split("\n");
  const blocks: ImmersiveBlock[] = [];
  let nextId = 0;
  let i = 0;

  while (i < lines.length) {
    const line = lines[i]!;

    // Skip blank lines
    if (!line.trim()) {
      i += 1;
      continue;
    }

    // 1. Fenced code block (Markdown)
    const fenceMatch = markdown ? line.match(FENCE_RE) : null;
    if (fenceMatch) {
      const markerChar = fenceMatch[2]![0]!;
      const markerLen = fenceMatch[2]!.length;
      const buf = [line];
      i += 1;
      while (i < lines.length) {
        const cur = lines[i]!;
        buf.push(cur);
        i += 1;
        const closeRe = new RegExp(`^\\s*${markerChar}{${markerLen},}\\s*$`);
        if (closeRe.test(cur)) {
          break;
        }
      }
      blocks.push({ kind: "code", raw: buf.join("\n") });
      continue;
    }

    // 2. HTML comment line (e.g., <!--LLVM PR SUMMARY COMMENT-->)
    if (markdown && /^\s*<!--[\s\S]*?-->\s*$/.test(line)) {
      blocks.push({ kind: "passthrough", raw: line });
      i += 1;
      continue;
    }

    // 3. Horizontal rule
    if (markdown && HR_RE.test(line)) {
      blocks.push({ kind: "passthrough", raw: line });
      i += 1;
      continue;
    }

    // 4. Heading
    const headingMatch = markdown ? line.match(HEADING_RE) : null;
    if (headingMatch) {
      const text = headingMatch[3]!.trim();
      blocks.push({
        kind: "heading",
        raw: line,
        translatableText: text,
        segmentId: nextId++,
        headingLevel: headingMatch[2]!.length,
      });
      i += 1;
      continue;
    }

    // 5. Quote block (`> ...`)
    if (/^\s*>/.test(line)) {
      const buf = [line];
      i += 1;
      while (i < lines.length && /^\s*>/.test(lines[i]!)) {
        buf.push(lines[i]!);
        i += 1;
      }
      const raw = buf.join("\n");
      const stripped = buf
        .map((l) => l.replace(/^\s*>\s?/, ""))
        .join("\n")
        .trim();
      if (stripped) {
        blocks.push({
          kind: "quote",
          raw,
          translatableText: stripped,
          segmentId: nextId++,
        });
      } else {
        blocks.push({ kind: "passthrough", raw });
      }
      continue;
    }

    // 6. List item (each item becomes its own translatable block)
    const listMatch = markdown ? line.match(LIST_ITEM_RE) : null;
    if (listMatch) {
      const indent = listMatch[1]!.length;
      const buf = [line];
      const textParts = [listMatch[3]!.trim()];
      i += 1;
      while (i < lines.length) {
        const cur = lines[i]!;
        if (
          !cur.trim() ||
          FENCE_RE.test(cur) ||
          HEADING_RE.test(cur) ||
          LIST_ITEM_RE.test(cur) ||
          /^\s*>/.test(cur) ||
          HR_RE.test(cur)
        ) {
          break;
        }
        buf.push(cur);
        textParts.push(cur.trim());
        i += 1;
      }
      const raw = buf.join("\n");
      const translatableText = textParts.join(" ").trim();
      if (translatableText) {
        blocks.push({
          kind: "list_item",
          raw,
          translatableText,
          segmentId: nextId++,
          indent,
        });
      } else {
        blocks.push({ kind: "passthrough", raw });
      }
      continue;
    }

    // 7. Standard paragraph (accumulates until blank line or structural block)
    const buf = [line];
    i += 1;
    while (i < lines.length) {
      const cur = lines[i]!;
      if (!cur.trim()) break;
      if (
        markdown &&
        (FENCE_RE.test(cur) ||
          HEADING_RE.test(cur) ||
          LIST_ITEM_RE.test(cur) ||
          HR_RE.test(cur))
      ) {
        break;
      }
      if (/^\s*>/.test(cur)) break;
      buf.push(cur);
      i += 1;
    }
    const raw = buf.join("\n");
    blocks.push({
      kind: "paragraph",
      raw,
      translatableText: raw.trim(),
      segmentId: nextId++,
    });
  }

  return blocks;
}

/**
 * Packs translatable blocks into a single tagged payload for one-shot translation.
 */
export function packImmersiveSegments(blocks: ReadonlyArray<ImmersiveBlock>): string {
  const translatable = blocks.filter(
    (b): b is Extract<ImmersiveBlock, { segmentId: number }> =>
      "segmentId" in b,
  );
  if (translatable.length === 0) return "";
  if (translatable.length === 1) {
    return translatable[0]!.translatableText;
  }
  return translatable
    .map((b) => `[[${b.segmentId}]]\n${b.translatableText}\n[[/${b.segmentId}]]`)
    .join("\n\n");
}

/**
 * Unpacks tagged translation output back into a `segmentId -> translatedText` map.
 */
export function unpackImmersiveSegments(
  translated: string,
  blocks: ReadonlyArray<ImmersiveBlock>,
): Map<number, string> {
  const result = new Map<number, string>();
  const translatable = blocks.filter(
    (b): b is Extract<ImmersiveBlock, { segmentId: number }> =>
      "segmentId" in b,
  );
  if (translatable.length === 0) return result;

  if (translatable.length === 1) {
    const cleaned = translated
      .replace(/^\[\[0\]\]\s*/i, "")
      .replace(/\s*\[\[\/0\]\]$/i, "")
      .trim();
    if (cleaned) {
      result.set(translatable[0]!.segmentId, cleaned);
    }
    return result;
  }

  const tagRe = /\[\[(\d+)\]\]([\s\S]*?)\[\[\/\1\]\]/g;
  for (const match of translated.matchAll(tagRe)) {
    const id = Number.parseInt(match[1]!, 10);
    const text = match[2]!.trim();
    if (!Number.isNaN(id) && text) {
      result.set(id, text);
    }
  }

  // Graceful fallback if the model stripped tags: split by blank lines when counts match.
  if (result.size === 0) {
    const parts = translated
      .split(/\n{2,}/)
      .map((s) => s.trim())
      .filter(Boolean);
    if (parts.length === translatable.length) {
      translatable.forEach((block, idx) => {
        result.set(block.segmentId, parts[idx]!);
      });
    } else if (translated.trim()) {
      result.set(translatable[translatable.length - 1]!.segmentId, translated.trim());
    }
  }

  return result;
}
