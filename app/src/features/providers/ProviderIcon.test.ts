import { describe, expect, it } from "vitest";
import { ICON_OVERRIDES, monogram } from "./ProviderIcon";

describe("monogram", () => {
  it("keeps similar provider names apart", () => {
    expect(monogram("OpenAI")).toBe("OA");
    expect(monogram("OpenRouter")).toBe("OR");
    expect(monogram("Ollama")).toBe("OL");
    expect(monogram("NVIDIA NIM")).toBe("NN");
    expect(monogram("Google Gemini")).toBe("GG");
    expect(monogram("Groq")).toBe("GR");
  });
});

describe("icon overrides", () => {
  it("only ScoutCode has a bundled logo, with its tooltip", () => {
    expect(Object.keys(ICON_OVERRIDES)).toEqual(["scoutcode"]);
    expect(ICON_OVERRIDES["scoutcode"].tooltip).toBe("powered by Gentra's thing");
  });
});
