import { detectShikiLanguage, ensureLanguageLoaded } from "../utils/shiki";

export const loadEditor = () => import("../components/MonacoSource");
export function warmSource(path?: string) {
  void loadEditor().catch(() => {}); // Lazy boundary handles an actual open failure.
  const language = path && detectShikiLanguage(path);
  if (language) void ensureLanguageLoaded(language);
}
