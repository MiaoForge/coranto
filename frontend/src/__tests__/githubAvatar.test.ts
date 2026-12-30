// @vitest-environment node
import { afterEach, expect, it, vi } from "vitest";
import { loadGithubAvatar } from "../utils/githubAvatar";

const url = "https://avatars.githubusercontent.com/example?s=64";
const week = 7 * 24 * 60 * 60 * 1000;

function setup() {
  vi.useFakeTimers();
  const entries = new Map<string, Response>();
  const cache = {
    match: async (key: string) => entries.get(key)?.clone(),
    put: async (key: string, entry: Response) => { entries.set(key, entry); },
  };
  vi.stubGlobal("caches", { open: async () => cache });
  const fetchImage = vi.fn(async () => new Response("first", { headers: { "Content-Type": "image/png" } }));
  vi.stubGlobal("fetch", fetchImage);
  return fetchImage;
}

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("shares a download between repositories and reuses the cached owner in discussions", async () => {
  const fetchImage = setup();
  const show = vi.fn();
  await Promise.all([loadGithubAvatar(url, true, show), loadGithubAvatar(url, true, show)]);
  await loadGithubAvatar(url, false, show);
  await loadGithubAvatar(url, true, show);
  expect(fetchImage).toHaveBeenCalledTimes(1);
  expect(show).toHaveBeenCalledTimes(4);
  expect(show).toHaveBeenLastCalledWith(expect.any(Blob));
});

it("shows stale bytes first, retains them offline and replaces them after recovery", async () => {
  const fetchImage = setup();
  const seen: Array<Blob | string> = [];
  const load = () => loadGithubAvatar(url, true, image => seen.push(image));
  await load();
  vi.advanceTimersByTime(week);
  fetchImage.mockRejectedValueOnce(new Error("offline"));
  await load();
  expect(seen).toHaveLength(2);
  fetchImage.mockResolvedValueOnce(new Response("new", { headers: { "Content-Type": "image/jpeg" } }));
  await load();
  await load();
  expect(await Promise.all(seen.map(image => typeof image === "string" ? image : image.text())))
    .toEqual(["first", "first", "first", "new", "new"]);
  expect(fetchImage).toHaveBeenCalledTimes(3);
});
