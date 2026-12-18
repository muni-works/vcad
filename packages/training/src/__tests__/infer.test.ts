/**
 * Tests for the inference call sites against the AI SDK.
 *
 * `infer.ts` types its model as `any`, so the compiler cannot tell whether
 * the options it passes to `generateText` / `streamText` still mean what
 * they used to after an SDK major. These tests drive both entry points
 * through the SDK's own mock model and assert on what the model receives
 * and what comes back. No network, no API keys.
 */

import { afterEach, describe, expect, it, vi } from "vitest";
import { simulateReadableStream } from "ai";
import { MockLanguageModelV4 } from "ai/test";
import {
  createAnthropicInferModel,
  createGatewayInferModel,
  createHuggingFaceInferModel,
  createOllamaInferModel,
  infer,
  inferStreaming,
} from "../infer.js";

const usage = {
  inputTokens: {
    total: 12,
    noCache: 12,
    cacheRead: undefined,
    cacheWrite: undefined,
  },
  outputTokens: { total: 7, text: 7, reasoning: undefined },
};

const finishReason = { unified: "stop" as const, raw: "stop" };

describe("infer", () => {
  it("sends the system prompt, the user prompt and the call settings", async () => {
    const model = new MockLanguageModelV4({
      modelId: "mock-model",
      doGenerate: {
        content: [{ type: "text", text: "C 10 20 5" }],
        finishReason,
        usage,
        warnings: [],
      },
    });

    const result = await infer(model, "a 10x20x5 plate", {
      maxTokens: 64,
      temperature: 0.1,
    });

    expect(model.doGenerateCalls).toHaveLength(1);
    const call = model.doGenerateCalls[0]!;
    expect(call.maxOutputTokens).toBe(64);
    expect(call.temperature).toBe(0.1);

    const [system, user] = call.prompt;
    expect(system?.role).toBe("system");
    expect(system?.content).toContain("Output ONLY the VCode code");
    expect(user?.role).toBe("user");
    expect(user?.content).toEqual([{ type: "text", text: "a 10x20x5 plate" }]);

    expect(result.ir).toBe("C 10 20 5");
    expect(result.model).toBe("mock-model");
    expect(result.outputTokens).toBe(7);
  });

  it("strips a markdown fence from the reply", async () => {
    const model = new MockLanguageModelV4({
      doGenerate: {
        content: [{ type: "text", text: "```\nS 5\n```" }],
        finishReason,
        usage,
        warnings: [],
      },
    });

    const result = await infer(model, "a sphere");

    expect(result.ir).toBe("S 5");
  });
});

describe("inferStreaming", () => {
  it("streams tokens, then reports the text and the usage", async () => {
    const model = new MockLanguageModelV4({
      modelId: "mock-stream",
      doStream: {
        stream: simulateReadableStream({
          chunks: [
            { type: "stream-start", warnings: [] },
            { type: "text-start", id: "t" },
            { type: "text-delta", id: "t", delta: "Y 3" },
            { type: "text-delta", id: "t", delta: " 5" },
            { type: "text-end", id: "t" },
            { type: "finish", finishReason, usage },
          ],
        }),
      },
    });

    const tokens: Array<[string, string]> = [];
    const result = await inferStreaming(model, "a cylinder", {
      maxTokens: 32,
      onToken: (token, partial) => tokens.push([token, partial]),
    });

    expect(tokens).toEqual([
      ["Y 3", "Y 3"],
      [" 5", "Y 3 5"],
    ]);

    expect(model.doStreamCalls).toHaveLength(1);
    const call = model.doStreamCalls[0]!;
    expect(call.maxOutputTokens).toBe(32);
    expect(call.temperature).toBe(0.3);
    expect(call.prompt[0]?.role).toBe("system");

    expect(result.ir).toBe("Y 3 5");
    expect(result.model).toBe("mock-stream");
    expect(result.outputTokens).toBe(7);
  });
});

describe("provider factories", () => {
  afterEach(() => {
    vi.unstubAllEnvs();
  });

  it("build a model for the requested id on every backend", () => {
    const models = [
      createOllamaInferModel("qwen2.5:3b"),
      createHuggingFaceInferModel("vcad/cad0-0.5b", "test-token"),
      createAnthropicInferModel("claude-3-5-haiku-20241022", "test-key"),
      createGatewayInferModel("anthropic/claude-3-5-haiku-latest"),
    ];

    expect(models.map((model) => model.modelId)).toEqual([
      "qwen2.5:3b",
      "vcad/cad0-0.5b",
      "claude-3-5-haiku-20241022",
      "anthropic/claude-3-5-haiku-latest",
    ]);
  });

  it("refuses to build an Anthropic model without a key", () => {
    vi.stubEnv("ANTHROPIC_API_KEY", "");

    expect(() => createAnthropicInferModel()).toThrow("ANTHROPIC_API_KEY");
  });
});
