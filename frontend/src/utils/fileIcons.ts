type Associations = Readonly<Record<string, string>>;
declare const __MATERIAL_ICONS__: {
  names: Associations;
  extensions: Associations;
  folders: Associations;
  expanded: Associations;
};

const icons = __MATERIAL_ICONS__;
const base = import.meta.env.DEV
  ? "/node_modules/material-icon-theme/icons/"
  : import.meta.env.BASE_URL + "material-icons/";

function lookup(map: Associations, key: string) {
  return Object.hasOwn(map, key) ? map[key] : undefined;
}

// LLVM IR, machine IR and TableGen have no upstream Material association.
const llvm: Associations = {
  ll: "assembly.svg",
  mir: "assembly.svg",
  td: "table.svg",
};

export function materialIconUrl(path: string, expanded?: boolean) {
  const name = path.slice(path.lastIndexOf("/") + 1).toLowerCase();
  if (expanded !== undefined) {
    const folder = lookup(expanded ? icons.expanded : icons.folders, name);
    return base + (folder ?? (expanded ? "folder-open.svg" : "folder.svg"));
  }
  let file = lookup(icons.names, name);
  // Prefer compound extensions like test.ts over ts.
  for (
    let dot = name.indexOf(".");
    !file && dot >= 0;
    dot = name.indexOf(".", dot + 1)
  ) {
    const suffix = name.slice(dot + 1);
    file = lookup(icons.extensions, suffix) ?? lookup(llvm, suffix);
  }
  return base + (file ?? "file.svg");
}
