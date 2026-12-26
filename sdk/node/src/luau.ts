import type { LuauValue } from "./types.js";

/**
 * A Luau string literal holding `text` exactly: printable ASCII stays as it
 * is, everything else (quotes, backslashes, newlines, every byte of non-ASCII
 * UTF-8) becomes a three-digit decimal escape. Safe to paste into any script.
 */
export function luauString(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let out = '"';
  for (const b of bytes) {
    if (b >= 0x20 && b < 0x7f && b !== 0x22 && b !== 0x5c) out += String.fromCharCode(b);
    else out += "\\" + String(b).padStart(3, "0");
  }
  return out + '"';
}

/**
 * Converts a returned value to JavaScript where its text form is exact:
 * `number` -> number, `boolean` -> boolean, `nil` -> null, `string` -> string.
 * Anything else (Vector3, Instance, table...) stays its `tostring` text.
 */
export function luauToJs(v: LuauValue): string | number | boolean | null {
  switch (v.type) {
    case "nil":
      return null;
    case "boolean":
      return v.value === "true";
    case "number": {
      if (v.value === "inf") return Infinity;
      if (v.value === "-inf") return -Infinity;
      if (v.value === "nan" || v.value === "-nan") return NaN;
      const n = Number(v.value);
      return Number.isNaN(n) ? v.value : n;
    }
    default:
      return v.value;
  }
}
