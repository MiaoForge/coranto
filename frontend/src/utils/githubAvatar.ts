const maxAge = 7 * 24 * 60 * 60 * 1000;
const pending = new Map<string, Promise<Blob>>();

function refresh(cache: Cache, url: string): Promise<Blob> {
  const existing = pending.get(url);
  if (existing) return existing;
  const request = (async () => {
    const response = await fetch(url, {
      credentials: "omit",
      referrerPolicy: "no-referrer",
      signal: AbortSignal.timeout(10_000),
    });
    if (!response.ok || !response.headers.get("content-type")?.startsWith("image/")) {
      throw new Error("Invalid avatar response");
    }
    const image = await response.blob();
    if (!image.size) throw new Error("Empty avatar");
    const entry = new Response(image, { headers: { "x-cached-at": String(Date.now()) } });
    // Quota failures should not prevent rendering a downloaded image.
    await cache.put(url, entry).catch(() => {});
    return image;
  })().finally(() => pending.delete(url));
  pending.set(url, request);
  return request;
}

// Only persist CLI account and repository owner images. Discussion authors can reuse them without
// turning every long thread into a permanent cache of unrelated avatars.
export async function loadGithubAvatar(
  url: string,
  persist: boolean,
  show: (image: Blob | string) => void,
) {
  let cached = false;
  try {
    const cache = await caches.open("coranto-github-avatars-v1");
    const entry = await cache.match(url);
    if (entry) {
      show(await entry.blob());
      cached = true;
      if (!persist || Date.now() - Number(entry.headers.get("x-cached-at")) < maxAge) return;
    }
    show(persist ? await refresh(cache, url) : url);
  } catch {
    // Keep stale images offline. Without Cache Storage or CORS, use lazy <img>.
    if (!cached) show(url);
  }
}
