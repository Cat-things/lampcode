import { describe, expect, it } from "vitest";
import { hasStoredKey, keyLabel } from "./keys";

describe("key labels", () => {
  it("names the AWS profile source and does not offer to delete it", () => {
    const k = { set: { source: "Profile", masked: "AWS profile default" } } as const;
    expect(keyLabel(k)).toBe("AWS profile default (shared credentials file)");
    expect(hasStoredKey(k)).toBe(false);
  });

  it("only keychain and file keys are removable", () => {
    expect(hasStoredKey({ set: { source: "Keychain", masked: "gsk...ABCD" } })).toBe(true);
    expect(hasStoredKey({ set: { source: "AgeFile", masked: "gsk...ABCD" } })).toBe(true);
    expect(hasStoredKey({ set: { source: "Env", masked: "gsk...ABCD" } })).toBe(false);
    expect(hasStoredKey("missing")).toBe(false);
  });
});
