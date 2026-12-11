import type { KeyPreview, KeyState } from "../../ipc/bindings";

export function savedKey(k: KeyState): KeyPreview | null {
  return typeof k === "object" && k.set ? k.set : null;
}

/** A key LampCode itself stores (and so can remove), as opposed to one read from env vars or a profile file. */
export function hasStoredKey(k: KeyState): boolean {
  const set = savedKey(k);
  return !!set && (set.source === "Keychain" || set.source === "AgeFile");
}

export function keyLabel(k: KeyState): string {
  if (k === "notNeeded") return "No key needed";
  if (k === "missing") return "No key";
  if (k === "locked") return "Locked (unlock the key file)";
  const set = savedKey(k);
  if (set) {
    const where =
      set.source === "Env"
        ? "from env var"
        : set.source === "Keychain"
          ? "keychain"
          : set.source === "Profile"
            ? "shared credentials file"
            : "encrypted file";
    return `${set.masked} (${where})`;
  }
  return `Error: ${typeof k === "object" ? k.error : k}`;
}
