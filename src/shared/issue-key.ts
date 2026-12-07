// An issue's key as the Durable Object stores and sends it, naming its tracker: `linear:<id>`
// for a Linear issue by its ID, `shortcut:<id>` for a Shortcut story by its number. Its twin
// is `TrackedId` in cli/src/plain.rs, pinned through test/contract.json.
export const ISSUE_KEY = /^(linear:[A-Za-z0-9][A-Za-z0-9-]{0,63}|shortcut:[1-9][0-9]{0,11})$/;

const LINEAR = "linear:";

// A Linear issue's key, from the ID Linear gave it.
export function linearKey(id: string): string {
  return LINEAR + id;
}

// A Shortcut story's key, from its public ID.
export function shortcutKey(storyId: number): string {
  return `shortcut:${storyId}`;
}

// Whether the key is a Shortcut story's.
export function isShortcutKey(key: string): boolean {
  return key.startsWith("shortcut:");
}

// An issue's identifier in either tracker: a Linear issue's `TW-123` (shared/linear.ts,
// IDENTIFIER), a Shortcut story's `sc-123`, as its branches carry it.
export const ANY_IDENTIFIER = /^([A-Z][A-Z0-9]{0,15}-\d{1,9}|sc-[1-9][0-9]{0,8})$/;
