import { describe, expect, it } from "vitest";
import type { ResolvedAliasPath } from "../generated/api";
import { aliasErrorText, aliasExpectation } from "./aliasPath";

describe("dynamic favorite API adapters (task 5.1)", () => {
  const literal: ResolvedAliasPath = {
    text: "@build/child", alias: "build", favorite_id: "build-id",
    label: "Build", rest: "child", display: "/build/child", store_revision: "rev-a",
    target: { kind: "local", segments: [{ kind: "native", encoding: "unix-bytes", hex: "ff" }] },
    directory_intent: false, bare: false,
  };

  it("keeps an explicit resolution reference and exact native destination at commit", () => {
    const dynamic_resolution = { intent: "show-target-build", generation: 4 };
    const expectation = aliasExpectation({ ...literal, dynamic_resolution });
    expect(expectation.dynamic_resolution).toEqual(dynamic_resolution);
    expect(expectation.target).toEqual(literal.target);
    expect(aliasExpectation(literal)).toEqual({
      text: literal.text, store_revision: literal.store_revision, target: literal.target,
      directory_intent: literal.directory_intent, bare: literal.bare,
    });
  });

  it("renders typed needs-resolution and other dynamic refusals", () => {
    expect(aliasErrorText({ kind: "dynamic_target", text: "@build", favorite_id: "build-id",
      error: { kind: "needs_resolution", template: "{repo}/builds" },
    })).toBe("Use Show target to resolve this dynamic favorite before choosing it.");
    expect(aliasErrorText({ kind: "dynamic_target", text: "@build", favorite_id: "build-id",
      error: { kind: "undefined_variable", name: "BUILD_ROOT" },
    })).toBe("This dynamic favorite cannot be used: undefined variable.");
  });
});
