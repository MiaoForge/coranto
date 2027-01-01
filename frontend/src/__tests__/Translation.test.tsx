import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { clearInlineTranslationCache } from "../components/InlineTranslation";
import { DiscussionTab } from "../components/DiscussionTab";
import { ReviewEditor } from "../components/ReviewEditor";
import { TranslationSettings } from "../components/TranslationSettings";
import {
  packImmersiveSegments,
  parseImmersiveBlocks,
  unpackImmersiveSegments,
} from "../utils/immersiveBlocks";
import type { TranslationSettingsDto } from "../generated";
import { useUiStore } from "../store/uiStore";
import { useState } from "react";

function renderWithQuery(ui: React.ReactElement) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>{ui}</QueryClientProvider>,
  );
}

describe("Native translation", () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    clearInlineTranslationCache();
    useUiStore.setState({ settingsOpen: false, settingsSection: "general" });
  });

  it("auto-saves vendor/model/thinking level and loads models automatically after saving API key", async () => {
    const user = userEvent.setup();
    let currentState: TranslationSettingsDto = {
      vendor: "agent",
      reading_target_language: "",
      providers: {
        openai: {
          base_url: "https://api.openai.com/v1",
          model: "",
          reasoning_effort: "",
          has_api_key: false,
        },
        deepseek: {
          base_url: "https://api.deepseek.com/v1",
          model: "",
          reasoning_effort: "",
          has_api_key: false,
        },
      },
      agent: {},
    };

    vi.spyOn(apiClient, "getTranslationSettings").mockImplementation(
      async () => currentState,
    );
    vi.spyOn(apiClient, "listAgentProviders").mockResolvedValue({
      providers: [
        {
          kind: "codex",
          display_name: "Codex",
          executable: "codex-acp",
          installed: true,
          acp_capable: true,
          auth_state: "authenticated",
        },
      ],
      preferences: { primary: "codex", disabled: [], models: {} },
      codex_models: [],
    });
    const listModelsSpy = vi
      .spyOn(apiClient, "listTranslationModels")
      .mockResolvedValue({
        vendor: "deepseek",
        models: [
          { id: "deepseek-chat", name: "deepseek-chat", efforts: [] },
          {
            id: "deepseek-reasoner",
            name: "deepseek-reasoner",
            efforts: [],
          },
        ],
      });
    const modelInfoSpy = vi
      .spyOn(apiClient, "getTranslationModelInfo")
      .mockImplementation(async ({ vendor, model }) => ({
        vendor,
        model,
        efforts: model === "deepseek-reasoner" ? ["low", "high"] : [],
      }));
    const saveSpy = vi
      .spyOn(apiClient, "saveTranslationSettings")
      .mockImplementation(async (req) => {
        const nextProviders = { ...currentState.providers };
        for (const [k, upd] of Object.entries(req.providers)) {
          const vendorKey = k as keyof typeof nextProviders;
          if (!upd) continue;
          const prev = nextProviders[vendorKey] ?? {
            base_url: "",
            model: "",
            reasoning_effort: "",
            has_api_key: false,
          };
          const hasKey = upd.clear_api_key
            ? false
            : upd.api_key
              ? true
              : prev.has_api_key;
          nextProviders[vendorKey] = {
            base_url: upd.base_url ?? prev.base_url,
            model: upd.model,
            reasoning_effort: upd.reasoning_effort ?? prev.reasoning_effort,
            has_api_key: hasKey,
            api_key_hint: hasKey ? "sk-•••1234" : undefined,
          };
        }
        currentState = {
          vendor: req.vendor,
          reading_target_language: req.reading_target_language,
          providers: nextProviders,
          agent: req.agent,
        };
        return currentState;
      });
    const probeSpy = vi.spyOn(apiClient, "probeTranslation").mockResolvedValue({
      ok: true,
      vendor: "deepseek",
      provider_label: "DeepSeek · deepseek-reasoner",
      model: "deepseek-reasoner",
      translated_sample: "修复会话过期时的空指针解引用。",
      elapsed_ms: 210,
    });

    renderWithQuery(<TranslationSettings />);

    // Switch to Direct API mode and pick DeepSeek — Base URL hidden, model empty/disabled.
    await user.click(await screen.findByRole("button", { name: "直连 API" }));
    await user.click(await screen.findByRole("radio", { name: "DeepSeek" }));
    expect(screen.queryByLabelText("自定义接口地址")).toBeNull();
    expect(screen.getByLabelText("模型")).toHaveValue("");
    expect(screen.getByLabelText("模型")).toBeDisabled();

    // Enter API Key and click "保存密钥" — saves key, collapses editor to masked badge, auto-loads models.
    await user.type(screen.getByLabelText("API Key"), "sk-test-1234");
    await user.click(screen.getByRole("button", { name: "保存密钥" }));
    await waitFor(() => expect(listModelsSpy).toHaveBeenCalledTimes(1));
    expect(await screen.findByText("sk-•••1234")).toBeVisible();
    expect(await screen.findByText(/已从服务商获取 2 个可用模型/)).toBeVisible();

    // First model (deepseek-chat) has no thinking efforts -> disabled.
    await waitFor(() => expect(modelInfoSpy).toHaveBeenCalledWith({
      vendor: "deepseek",
      model: "deepseek-chat",
    }));
    expect(screen.getByLabelText("思考程度")).toBeDisabled();

    // Pick reasoning model -> automatically queries model-info and enables thinking dropdown.
    await user.selectOptions(screen.getByLabelText("模型"), "deepseek-reasoner");
    await waitFor(() => expect(modelInfoSpy).toHaveBeenCalledWith({
      vendor: "deepseek",
      model: "deepseek-reasoner",
    }));
    await waitFor(() =>
      expect(screen.getByLabelText("思考程度")).not.toBeDisabled(),
    );
    await user.selectOptions(screen.getByLabelText("思考程度"), "low");
    await waitFor(() =>
      expect(currentState.providers.deepseek?.reasoning_effort).toBe("low"),
    );

    await user.click(screen.getByRole("button", { name: "测试翻译" }));
    expect(await screen.findByText(/修复会话过期时的空指针解引用。/)).toBeVisible();
    expect(probeSpy).toHaveBeenCalledTimes(1);
    expect(saveSpy).toHaveBeenCalled();
  });

  it("translates discussion messages inline and caches results on toggle", async () => {
    const user = userEvent.setup();
    const translateSpy = vi
      .spyOn(apiClient, "translateText")
      .mockResolvedValue({
        mode: "reading",
        vendor: "gemini",
        provider_label: "Google Gemini · gemini-2.5-flash",
        translated_text: "请避免在这里使用 unwrap()。",
        target_language: "zh-CN",
        stripped_forbidden_trailers: false,
        warnings: [],
      });

    renderWithQuery(
      <DiscussionTab
        protocol="github_pr"
        itemId="item-1"
        latestRevision="rev-1"
        detail={null}
        discussion={{
          item_id: "item-1",
          protocol: "github_pr",
          messages: [
            {
              id: "msg-1",
              revision: "rev-1",
              author_name: "Alice",
              author_login: "alice",
              body: "Please avoid unwrap() here.",
              sent_at: 1_700_000_000,
              depth: 0,
              is_reply: false,
              is_resolved: false,
              is_outdated: false,
              file_refs: [],
            },
          ],
        }}
        isLoading={false}
        errorMessage={null}
        onJumpToCode={vi.fn()}
        onReplyToFloor={vi.fn()}
      />,
    );

    const translateBtn = screen.getByRole("button", { name: "翻译" });
    await user.click(translateBtn);
    expect(await screen.findByText("请避免在这里使用 unwrap()。")).toBeVisible();
    expect(translateSpy).toHaveBeenCalledTimes(1);

    await user.click(screen.getByRole("button", { name: "隐藏译文" }));
    expect(screen.queryByText("请避免在这里使用 unwrap()。")).toBeNull();
    await user.click(screen.getByRole("button", { name: "翻译" }));
    expect(screen.getByText("请避免在这里使用 unwrap()。")).toBeVisible();
    expect(translateSpy).toHaveBeenCalledTimes(1);
  });

  it("translates review drafts to English with reversible replace and undo", async () => {
    const user = userEvent.setup();
    vi.spyOn(apiClient, "translateText").mockResolvedValue({
      mode: "github_pr_comment",
      vendor: "openai",
      provider_label: "OpenAI · gpt-4o-mini",
      translated_text: "Could we handle the timeout error explicitly here?",
      target_language: "en",
      stripped_forbidden_trailers: false,
      warnings: [],
    });

    function Harness() {
      const [text, setText] = useState("这里能否显式处理超时错误？");
      return (
        <ReviewEditor
          label="评论"
          translateMode="github_pr_comment"
          value={text}
          onChange={setText}
          placeholder="写下评论"
        />
      );
    }

    renderWithQuery(<Harness />);

    await user.click(screen.getByRole("button", { name: "译为英文" }));
    expect(
      await screen.findByText(
        "Could we handle the timeout error explicitly here?",
      ),
    ).toBeVisible();

    await user.click(screen.getByRole("button", { name: "替换草稿" }));
    expect(screen.getByLabelText("评论")).toHaveValue(
      "Could we handle the timeout error explicitly here?",
    );

    await user.click(screen.getByRole("button", { name: "撤销替换" }));
    expect(screen.getByLabelText("评论")).toHaveValue(
      "这里能否显式处理超时错误？",
    );
  });

  it("splits markdown into immersive blocks without sending or duplicating fenced code", () => {
    const md = [
      "## Summary",
      "",
      "Fix expired session dereference.",
      "",
      "- Check expiry under read lock.",
      "",
      "```rust",
      "if session.is_expired(now) {",
      "    return Err(Expired);",
      "}",
      "```",
    ].join("\n");

    const blocks = parseImmersiveBlocks(md, true);
    expect(blocks.map((b) => b.kind)).toEqual([
      "heading",
      "paragraph",
      "list_item",
      "code",
    ]);

    const packed = packImmersiveSegments(blocks);
    expect(packed).toContain("[[0]]");
    expect(packed).toContain("[[2]]");
    expect(packed).not.toContain("session.is_expired");

    const unpacked = unpackImmersiveSegments(
      "[[0]]\n摘要\n[[/0]]\n\n[[1]]\n修复过期会话解引用问题。\n[[/1]]\n\n[[2]]\n在读锁下检查过期时间。\n[[/2]]",
      blocks,
    );
    expect(unpacked.get(0)).toBe("摘要");
    expect(unpacked.get(1)).toBe("修复过期会话解引用问题。");
    expect(unpacked.get(2)).toBe("在读锁下检查过期时间。");
  });
});
