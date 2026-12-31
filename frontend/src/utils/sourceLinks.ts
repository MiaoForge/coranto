import { createContext } from "react";
import type { ElementContent, Root, RootContent } from "hast";
import type { SourceLocation } from "../store/sourceBuffers";

export const SourceLinks = createContext<{
  root: string;
  open: (where: SourceLocation) => void;
} | null>(null);

const suffix = /(?::|#L)([1-9]\d{0,8})(?:(?::|C)([1-9]\d{0,8}))?(?:-L?\d+)?$/;
const filename =
  /(?:\.[a-zA-Z][\w+-]{0,14}|(?:^|\/)(?:CMakeLists\.txt|Makefile|Dockerfile|BUILD|LICENSE))$/;
export function sourceLocation(
  target: string,
  root: string,
): SourceLocation | undefined {
  const match = suffix.exec(target);
  let path = match ? target.slice(0, match.index) : target;
  try {
    path = decodeURIComponent(path);
  } catch {
    return;
  }
  if (path.startsWith("file:///")) path = path.slice(7);
  if (path.startsWith(root + "/")) path = path.slice(root.length + 1);
  path = path.replace(/^\.\//, "");
  if (
    !path ||
    path.length > 4096 ||
    /[:?#\\]/.test(path) ||
    /\p{Cc}/u.test(path)
  )
    return;
  if (
    path
      .split("/")
      .some(
        (part) =>
          !part ||
          /^(?:\.{1,2}|\.git|\.coranto|\.ssh|\.gnupg|\.env(?:\..*)?|.*\.(?:pem|key))$/i.test(
            part,
          ),
      )
  )
    return;
  if (!filename.test(path) && !match && !path.includes("/")) return;
  return {
    path,
    line: match ? Number(match[1]) : undefined,
    column: match?.[2] ? Number(match[2]) : undefined,
  };
}

// Transform only prose, inline code and local Markdown links. Never make
// examples in fenced code blocks interactive or nest controls inside links.
export function linkSourceFiles() {
  return (tree: Root) => {
    const walk = (node: RootContent): ElementContent[] => {
      if (node.type === "element") {
        if (node.tagName === "a") {
          const href = node.properties.href;
          if (typeof href === "string" && !/^(?:https?:|mailto:|#)/i.test(href))
            node.properties.sourceTarget = href;
        } else if (node.tagName !== "pre")
          node.children = node.children.flatMap(walk);
        return [node];
      }
      if (node.type !== "text") return node.type === "doctype" ? [] : [node];
      const output: ElementContent[] = [];
      const pattern =
        /(?<![\w./:+-])(?:file:\/\/\/|\/|\.\/)?(?:[\w.+-]+\/)*[\w.+-]+\.[A-Za-z][\w+-]{0,14}(?:(?::|#L)[1-9]\d{0,8}(?:(?::|C)[1-9]\d{0,8})?(?:-L?\d+)?)?(?![\w/])/g;
      let start = 0;
      for (const match of node.value.matchAll(pattern)) {
        const ref = match[0];
        if (
          !ref.includes("/") &&
          !ref.includes(":") &&
          !ref.includes("#") &&
          !/\.(?:[ch]|cc|cpp|cxx|hpp|hh|inc|m|mm|ll|mir|td|s|rs|md|py|toml|tsx?|jsx?|json|txt|go|sh|java|cmake|ya?ml|css|html|swift|zig|rb|cu|def|hxx)$/i.test(
            ref,
          )
        )
          continue;
        output.push({
          type: "text",
          value: node.value.slice(start, match.index),
        });
        output.push({
          type: "element",
          tagName: "a",
          properties: { sourceTarget: ref },
          children: [{ type: "text", value: ref }],
        });
        start = match.index + ref.length;
      }
      output.push({ type: "text", value: node.value.slice(start) });
      return output;
    };
    tree.children = tree.children.flatMap(walk);
  };
}
