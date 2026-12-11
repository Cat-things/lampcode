import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    environment: "jsdom",
    include: ["src/**/*.test.{ts,tsx}"],
    // The first test in a file pays for cold module loading (markdown, highlighting), which
    // can pass 5s on a busy CI runner.
    testTimeout: 20_000,
  },
});
