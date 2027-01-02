import { FileIcon } from "../FileIcon";
import { tr } from "../../i18n";
import {
  ChevronDown,
  ChevronRight,
} from "lucide-react";
import {
  type DiffTreeNode,
} from "../../utils/diffLayout";
import { fileStatusBadge } from "./diffTabHelpers";

export function FileTreeBranch({
  nodes,
  currentFile,
  depth,
  collapsedDirs,
  onToggleDir,
  onSelectFile,
  onToggleViewed,
}: {
  nodes: ReadonlyArray<DiffTreeNode>;
  currentFile: number;
  depth: number;
  collapsedDirs: ReadonlySet<string>;
  onToggleDir: (path: string) => void;
  onSelectFile: (fileIndex: number) => void;
  onToggleViewed: (filePath: string, viewed: boolean) => void;
}) {
  return (
    <ul className="space-y-0.5">
      {nodes.map((node) => {
        if (node.kind === "dir") {
          const isCollapsed = collapsedDirs.has(node.path);
          return (
            <li key={`dir:${node.path}`}>
              <button
                type="button"
                aria-expanded={!isCollapsed}
                style={{ paddingLeft: `${4 + Math.min(depth, 6) * 8}px` }}
                className="w-full py-1 pr-2 rounded-[6px] flex items-center gap-1.5 text-[12px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer"
                onClick={() => onToggleDir(node.path)}
              >
                {isCollapsed ? (
                  <ChevronRight className="w-3 h-3 shrink-0" />
                ) : (
                  <ChevronDown className="w-3 h-3 shrink-0" />
                )}
                <FileIcon path={node.path} expanded={!isCollapsed} />
                <span className="truncate font-medium">{node.name}</span>
              </button>
              {!isCollapsed && (
                <FileTreeBranch
                  nodes={node.children}
                  currentFile={currentFile}
                  depth={depth + 1}
                  collapsedDirs={collapsedDirs}
                  onToggleDir={onToggleDir}
                  onSelectFile={onSelectFile}
                  onToggleViewed={onToggleViewed}
                />
              )}
            </li>
          );
        }

        const badge = fileStatusBadge(node.file.status);
        // Keep the distinguishing suffix visible when sibling names share a prefix.
        const name = Array.from(node.name);
        const suffix = name.length > 14 ? name.splice(-7).join("") : "";
        return (
          <li
            key={`file:${node.path}:${node.fileIndex}`}
            style={{ paddingLeft: `${4 + Math.min(depth, 6) * 8}px` }}
            className={`py-1 pr-1 rounded-[6px] flex items-center gap-1 text-ui-meta ${
              currentFile === node.fileIndex ? "bg-[#0071E3]/10 font-medium" : "hover:bg-black/[0.04]"
            }`}
          >
            <input
              type="checkbox"
              checked={node.file.viewed}
              aria-label={tr("标记 {0} 已阅", node.file.display_path)}
              className="w-3.5 h-3.5 shrink-0 accent-[#0071E3] cursor-pointer"
              onChange={(e) => onToggleViewed(node.file.display_path, e.target.checked)}
            />
            <button
              type="button"
              className="flex-1 min-w-0 flex items-center justify-between gap-1 text-left cursor-pointer"
              aria-current={currentFile === node.fileIndex ? "true" : undefined}
              title={node.file.display_path}
              aria-label={`${node.name} +${node.file.additions} -${node.file.deletions}`}
              onClick={() => onSelectFile(node.fileIndex)}
            >
              <span className="flex items-center gap-1 min-w-0">
                <span className={`font-mono-code text-[10.5px] font-semibold shrink-0 ${badge.className}`}>
                  {badge.label}
                </span>
                <FileIcon path={node.path} size={15} />
                <span
                  className={`flex min-w-0 font-mono-code text-ui-meta ${
                    node.file.viewed ? "text-[#86868B] line-through" : "text-[#1D1D1F]"
                  }`}
                >
                  <span className="truncate">{name.join("")}</span>
                  {suffix && <span className="shrink-0">{suffix}</span>}
                </span>
              </span>
              <span className="font-mono-code text-[10.5px] shrink-0 flex items-center gap-1">
                <span className="text-[#1A7F37]">+{node.file.additions}</span>
                <span className="text-[#CF222E]">-{node.file.deletions}</span>
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

