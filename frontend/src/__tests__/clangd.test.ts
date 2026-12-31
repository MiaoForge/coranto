import { readPreview } from "../api/readPreview";
import { detectShikiLanguage } from "../utils/shiki";

import { expect, it } from "vitest";
import { decodeSource } from "../api/decoders";

it("accepts clangd data and rejects incomplete or unknown semantic tokens", () => {
  const source = { directories: [], files: [], content: null, version: null };
  const analysis = {
    database: "shared",
    legend: ["type", "parameter"],
    tokens: [0, 3, 4, 1, 0],
    diagnostics: [
      {
        line: 2,
        column: 5,
        end_line: 2,
        end_column: 8,
        severity: 1,
        message: "Unknown identifier",
      },
    ],
  };
  expect(decodeSource(source)).toEqual(source);
  expect(decodeSource({ ...source, analysis }).analysis).toEqual(analysis);
  for (const tokens of [
    [0, 2],
    [0, 0, 1, 2, 0],
    [0, -1, 1, 0, 0],
  ]) {
    expect(() =>
      decodeSource({ ...source, analysis: { ...analysis, tokens } }),
    ).toThrow();
  }
});

it("preserves zero-based symbol ranges and completion edits", () => {
  const symbols = {
    incomplete: false,
    locations: [
      {
        path: "include/value.h",
        line: 0,
        column: 0,
        end_line: 0,
        end_column: 5,
      },
    ],
    completions: [
      {
        label: "size()",
        insert: "size()",
        detail: "size_t",
        rank: "a",
        kind: 2,
        start: 0,
        end: 2,
        snippet: true,
      },
    ],
  };
  const result = { directories: [], files: [], symbols };
  expect(decodeSource(result).symbols).toEqual(symbols);
  expect(() =>
    decodeSource({
      ...result,
      symbols: { ...symbols, locations: [{ path: "x.h" }] },
    }),
  ).toThrow();
});

it("aligns shared header and uppercase C grammars with clangd", () => {
  expect(detectShikiLanguage("include/EditedSource.h")).toBe("cpp");
  expect(detectShikiLanguage("source.C")).toBe("cpp");
  expect(detectShikiLanguage("source.c")).toBe("c");
});

it("decodes hover content and rejects malformed fields", () => {
  const symbols = {
    locations: [],
    completions: [],
    incomplete: false,
    hover: "**struct** Value",
  };
  const response = { files: [], directories: [], symbols };
  expect(decodeSource(response).symbols).toEqual(symbols);
  expect(() =>
    decodeSource({ ...response, symbols: { ...symbols, hover: 42 } }),
  ).toThrow();
});

it("delivers a split UTF-8 preview before the final analysis and rejects truncated streams", async () => {
  const encode = new TextEncoder();
  const frame = encode.encode(
    JSON.stringify({ files: ["类型"], directories: [] }) + "\n",
  );
  const final = encode.encode(
    JSON.stringify({ files: ["ok"], directories: [] }),
  );
  const seen: string[] = [];
  for (const full of [true, false]) {
    const body = new ReadableStream<Uint8Array>({
      start(controller) {
        for (const b of frame) controller.enqueue(Uint8Array.of(b));
        if (full) controller.enqueue(final);
        controller.close();
      },
    });
    const result = readPreview(body, decodeSource, (s) =>
      seen.push(...s.files),
    );
    if (full) expect((await result).files).toEqual(["ok"]);
    else await expect(result).rejects.toThrow();
  }
  expect(seen).toEqual(["类型", "类型"]);
});
