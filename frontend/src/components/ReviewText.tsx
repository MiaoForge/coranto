import { FileIcon } from "./FileIcon";
import { useContext } from "react";
import { SourceLinks, linkSourceFiles, sourceLocation } from "../utils/sourceLinks";
import { Fragment, jsx, jsxs } from "react/jsx-runtime";
import { toJsxRuntime } from "hast-util-to-jsx-runtime";
import type { Root } from "hast";
import Markdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { isSafeHttpUrl } from "../utils/links";

// Keep element types stable across query refreshes so links and selections retain focus.
const components: Components = {
  a: function Link({node,href,children}) {
    const source=useContext(SourceLinks);
    const target=node?.properties.sourceTarget;
    if(source && typeof target==="string"){
      const where=sourceLocation(target,source.root);
      if(where) return <button type="button" title={target} className="inline font-mono-code text-[0.95em] text-blue-700 hover:underline underline-offset-2 cursor-pointer text-left [overflow-wrap:anywhere]" onClick={()=>source.open(where)}>
        <FileIcon path={where.path} size={14} />{children}
      </button>;
    }
    return href && isSafeHttpUrl(href) ? (
    <a className="text-[#0058B3] underline underline-offset-2" href={href}
      target="_blank" rel="noopener noreferrer">{children}</a>
  ) : <>{children}</>;
  },
  img: ({ alt }) => <span>{alt}</span>,
  h1: ({children}) => <h1 className="mb-2 border-b pb-1 text-xl font-semibold">{children}</h1>,
  h2: ({children}) => <h2 className="mb-2 border-b pb-1 text-lg font-semibold">{children}</h2>,
  h3: ({children}) => <h3 className="mb-1 text-base font-semibold">{children}</h3>,
  p: ({children}) => <span className="block mb-2 last:mb-0">{children}</span>,
  code: ({children}) => <code className="font-mono-code rounded bg-black/[0.05] px-1 text-[0.95em]">{children}</code>,
  pre: ({children}) => <pre className="my-2 overflow-x-auto rounded-lg bg-[#F5F5F7] p-3 whitespace-pre [&_code]:bg-transparent [&_code]:p-0">{children}</pre>,
  blockquote: ({children}) => <blockquote className="my-2 border-l-2 pl-3 text-[#62626B]">{children}</blockquote>,
  ul: ({children}) => <ul className="my-1 pl-5 list-disc [&_.task-list-item]:list-none [&_input]:mr-1">{children}</ul>,
  ol: ({children}) => <ol className="pl-5 list-decimal">{children}</ol>,
  table: ({children}) => (
    <div className="my-2 overflow-x-auto">
      <table className="border-collapse text-left text-ui-sm [&_th]:bg-[#F5F5F7] [&_th]:p-2 [&_td]:p-2 [&_td]:border-b [&_td]:border-black/10">
        {children}
      </table>
    </div>
  ),
};

// Markdown is untrusted. Keep remote images inert and never insert raw HTML.
export function ReviewText({ text, tree }: { text: string; tree?: Root }) {
  const source=useContext(SourceLinks);
  if (tree) return toJsxRuntime(tree, { Fragment, jsx, jsxs, components, passNode: true });
  return (
    <Markdown skipHtml rehypePlugins={source ? [linkSourceFiles] : []} remarkPlugins={[remarkGfm]} components={components}>
      {text}
    </Markdown>
  );
}
