import { tr } from "../i18n";
/**
 * Formats an argv array into a single-line human-editable string that
 * round-trips losslessly through `parseRecipeArgs`, quoting any argument that
 * is empty or contains whitespace, quotes, or backslashes.
 */
export function formatRecipeArgs(args: ReadonlyArray<string>): string {
  return args
    .map((arg) => {
      if (arg.length > 0 && /^[^\s"'\\]+$/.test(arg)) {
        return arg;
      }
      const escaped = arg
        .replace(/\\/g, "\\\\")
        .replace(/"/g, '\\"')
        .replace(/\n/g, "\\n")
        .replace(/\r/g, "\\r")
        .replace(/\t/g, "\\t");
      return `"${escaped}"`;
    })
    .join(" ");
}

/**
 * Parses a shell-style argument string into an exact argv array, supporting
 * double quotes (with `\\`, `\"`, `\n`, `\r`, `\t` escapes), single quotes,
 * unquoted backslash escapes, and explicit empty quoted tokens (`""` / `''`).
 */
export function parseRecipeArgs(
  raw: string,
): { args: string[] } | { error: string } {
  const args: string[] = [];
  let current = "";
  let inToken = false;
  let quote: '"' | "'" | null = null;

  for (let i = 0; i < raw.length; i += 1) {
    const ch = raw[i]!;
    if (quote === '"') {
      if (ch === '"') {
        quote = null;
        continue;
      }
      if (ch === "\\") {
        if (i + 1 >= raw.length) {
          return { error: tr("参数不能以单独的反斜杠结尾") };
        }
        const next = raw[i + 1]!;
        i += 1;
        if (next === "n") {
          current += "\n";
        } else if (next === "r") {
          current += "\r";
        } else if (next === "t") {
          current += "\t";
        } else {
          current += next;
        }
        continue;
      }
      current += ch;
      continue;
    }

    if (quote === "'") {
      if (ch === "'") {
        quote = null;
        continue;
      }
      current += ch;
      continue;
    }

    if (/\s/.test(ch)) {
      if (inToken) {
        args.push(current);
        current = "";
        inToken = false;
      }
      continue;
    }

    inToken = true;
    if (ch === '"' || ch === "'") {
      quote = ch;
      continue;
    }
    if (ch === "\\") {
      if (i + 1 >= raw.length) {
        return { error: tr("参数不能以单独的反斜杠结尾") };
      }
      current += raw[i + 1]!;
      i += 1;
      continue;
    }
    current += ch;
  }

  if (quote === '"') {
    return { error: tr("参数中存在未闭合的双引号") };
  }
  if (quote === "'") {
    return { error: tr("参数中存在未闭合的单引号") };
  }
  if (inToken) {
    args.push(current);
  }
  return { args };
}
