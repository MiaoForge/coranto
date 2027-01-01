import { FileCode2, Folder, FolderOpen } from "lucide-react";
import { useUiStore } from "../store/uiStore";
import { materialIconUrl } from "../utils/fileIcons";

export function FileIcon({
  path,
  expanded,
  size = 16,
}: {
  path: string;
  /** Omit for files. Both true and false denote directories. */
  expanded?: boolean;
  size?: number;
}) {
  const theme = useUiStore((s) => s.preferences.fileIconTheme);
  if (theme === "none") return null;
  const style = "inline-block shrink-0 align-[-0.15em]";
  if (theme === "classic") {
    const Icon =
      expanded === undefined ? FileCode2 : expanded ? FolderOpen : Folder;
    return (
      <Icon
        aria-hidden
        size={size}
        className={
          style + (expanded === undefined ? " text-slate-500" : " text-sky-600")
        }
      />
    );
  }
  return (
    <img
      alt=""
      draggable={false}
      className={style}
      width={size}
      height={size}
      src={materialIconUrl(path, expanded)}
    />
  );
}
