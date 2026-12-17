/** A row in the address bar's suggestion list. Built by the Toolbar, drawn by suggest.html. */
export type Row =
  | { kind: "input"; text: string; isAddress: boolean }
  | { kind: "history"; url: string; title: string; favicon: string; bookmark: boolean }
  | { kind: "search"; text: string };

export type RowsPayload = { rows: Row[]; selected: number };

/** What suggest_pick opens for a row, and whether it must be searched for. */
export function pickArgs(row: Row) {
  switch (row.kind) {
    case "input":
      return { input: row.text, search: false };
    case "history":
      return { input: row.url, search: false };
    case "search":
      return { input: row.text, search: true };
  }
}

/** Rough mirror of resolve_input in lib.rs, only for the first row's icon and label. */
export function looksLikeAddress(text: string) {
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(text) || text.startsWith("browser://")) return true;
  return !text.includes(" ") && (text.includes(".") || text.startsWith("localhost"));
}
