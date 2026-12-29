import { diffArrays } from "diff";
import type { Element, ElementContent, Root, Text } from "hast";
import remarkGfm from "remark-gfm";
import remarkParse from "remark-parse";
import remarkRehype from "remark-rehype";
import { unified } from "unified";

// As in ReviewText, never enable raw HTML. Only Markdown-generated elements
// reach the renderer, which also restricts links and substitutes image alt text.
const parser = unified().use(remarkParse).use(remarkGfm).use(remarkRehype);
const words = typeof Intl.Segmenter === "function"
  ? new Intl.Segmenter("zh", { granularity: "word" }) : null;

type Token = { text: Text; start: number; end: number; key: string };

function parse(source: string) {
  const tree = parser.runSync(parser.parse(source));
  const tokens: Token[] = [];

  function visit(parent: Root | Element, context: string) {
    for (const child of parent.children) {
      if (child.type === "element") {
        // A changed link target or a formatting-only edit matters even when
        // the label stays the same. Never compare generated HTML strings.
        const href = child.tagName === "a" ? child.properties.href : "";
        visit(child, context + JSON.stringify([child.tagName, href]));
      } else if (child.type === "text" && child.value.trim()) {
        const value = child.value;
        const segments = parent.type === "element" && parent.tagName === "code" && !value.includes("\n")
          ? [value] : words ? Array.from(words.segment(value), part => part.segment) : Array.from(value);
        let start = 0;
        for (const segment of segments) {
          const end = start + segment.length;
          if (segment.trim()) tokens.push({ text: child, start, end, key: context + segment });
          start = end;
        }
      }
    }
  }
  visit(tree, "");
  return { tree, tokens };
}

// Only split text leaves. Wrapping Markdown source would break fences,
// table cells, links and emphasis spanning more than one changed word.
function highlight(tree: Root, changed: Token[], tagName: "del" | "ins", dense: boolean) {
  const background = tagName === "del"
    ? dense ? "bg-red-500/[0.075]" : "bg-red-100"
    : dense ? "bg-emerald-500/[0.09]" : "bg-emerald-100";
  const ranges = new Map<Text, {start: number; end: number}[]>();
  for (const {text, start, end} of changed) {
    const spans = ranges.get(text) ?? [];
    const last = spans.at(-1);
    if (last && !text.value.slice(last.end, start).trim()) last.end = end;
    else spans.push({start, end});
    ranges.set(text, spans);
  }
  function mark(child: ElementContent): ElementContent[] {
    if (child.type === "element") child.children = child.children.flatMap(mark);
    if (child.type !== "text") return [child];
    const spans = ranges.get(child);
    if (!spans) return [child];
    const result: ElementContent[] = [];
    let offset = 0;
    for (const {start, end} of spans) {
      if (offset < start) result.push({type:"text", value:child.value.slice(offset, start)});
      result.push({
        type: "element", tagName,
        properties: {className: [background, "no-underline"]},
        children: [{type:"text", value:child.value.slice(start, end)}],
      });
      offset = end;
    }
    if (offset < child.value.length) result.push({type:"text", value:child.value.slice(offset)});
    return result;
  }
  for (const block of tree.children) {
    if (block.type === "element") block.children = block.children.flatMap(mark);
  }
}

export function compareReviews(before: string, after: string) {
  if (before.length + after.length > 32000) return;
  const left = parse(before);
  const right = parse(after);
  const changes = diffArrays(left.tokens, right.tokens, {
    comparator: (a, b) => a.key === b.key, maxEditLength: 1024,
  });
  if (!changes) return;
  const deleted = changes.flatMap(part => part.removed ? part.value : []);
  const inserted = changes.flatMap(part => part.added ? part.value : []);
  // A nearly complete rewrite can otherwise turn both columns into solid
  // blocks of color. Keep short edits distinct even if every word changed.
  const changed = deleted.length + inserted.length;
  const dense = changed >= 20 && changed >= 0.6 * (left.tokens.length + right.tokens.length);
  highlight(left.tree, deleted, "del", dense);
  highlight(right.tree, inserted, "ins", dense);
  return { left: left.tree, right: right.tree, deleted: deleted.length, inserted: inserted.length, dense };
}
