import { generateManifest } from "material-icon-theme";
import { readFileSync } from "node:fs";
import { basename } from "node:path";
import type { Plugin } from "vite";

// Resolve the VS Code manifest at build time. The browser only requests the
// individual SVGs it displays, without loading the extension or its Node APIs.
export function materialIcons(): Plugin {
  const manifest = generateManifest();
  const assets = new Set<string>();
  function associations(
    key: "fileNames" | "fileExtensions" | "folderNames" | "folderNamesExpanded",
  ) {
    const entries = { ...manifest[key], ...manifest.light?.[key] };
    return Object.fromEntries(
      Object.entries(entries).map(([name, icon]) => {
        const path = manifest.iconDefinitions?.[icon]?.iconPath;
        if (!path) throw new Error(`Missing Material icon: ${icon}`);
        const file = basename(path);
        assets.add(file);
        return [name.toLowerCase(), file];
      }),
    );
  }
  const icons = {
    names: associations("fileNames"),
    extensions: associations("fileExtensions"),
    folders: associations("folderNames"),
    expanded: associations("folderNamesExpanded"),
  };
  for (const fallback of ["file", "folder", "folder-open", "assembly", "table"])
    assets.add(fallback + ".svg");

  const root = new URL("./node_modules/material-icon-theme/", import.meta.url);
  return {
    name: "coranto-material-icons",
    config: () => ({ define: { __MATERIAL_ICONS__: JSON.stringify(icons) } }),
    generateBundle() {
      for (const file of assets) {
        this.emitFile({
          type: "asset",
          fileName: "material-icons/" + file,
          source: readFileSync(new URL("icons/" + file, root)),
        });
      }
      this.emitFile({
        type: "asset",
        fileName: "material-icons/LICENSE.txt",
        source: readFileSync(new URL("LICENSE", root)),
      });
    },
  };
}
