import type { SourceLocation } from "../store/sourceBuffers";

export function SourceLog({
  text,
  root,
  open,
}: {
  text: string;
  root?: string;
  open?: (where: SourceLocation) => void;
}) {
  if (!open || !root) return <>{text}</>;
  return (
    <>
      {text
        .split(
          /(File [^\r\n]+? Line \d+|(?<![\w./+-])[\w./+-]+\.\w+:\d+(?::\d+)?)/g,
        )
        .map((part, index) => {
          if (index % 2 === 0) return part;
          const diagnostic = part.match(/^File (.+) Line (\d+)$/);
          const [raw = "", line, column] = diagnostic
            ? diagnostic.slice(1)
            : part.split(":");
          const path = raw.startsWith(root + "/")
            ? raw.slice(root.length + 1)
            : raw.replace(/^\.\//, "");
          if (path.startsWith("/") || path.split("/").includes(".."))
            return part;
          return (
            <button
              key={index}
              className="underline underline-offset-2 hover:text-white"
              onClick={() =>
                open({ path, line: Number(line), column: Number(column) || 1 })
              }
            >
              {part}
            </button>
          );
        })}
    </>
  );
}
