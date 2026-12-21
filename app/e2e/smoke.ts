// Smoke test of the built app: `xvfb-run -a pnpm --filter lampcode e2e [folder for screenshots]`.
import { rmSync } from "node:fs";
import { check, runSession } from "./session.ts";

const s = await runSession("sk-proj-e2eSmokeTestKey0123456789abcdefghij", process.argv[2]);
check(s.requests.length === 3, "the model got three requests");
check(s.requests[2].includes("untrusted_tool_output"), "the tool result is marked as untrusted");
rmSync(s.dir, { recursive: true });
