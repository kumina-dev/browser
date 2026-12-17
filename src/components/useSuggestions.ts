import { useEffect, useRef, useState } from "preact/hooks";
import type { RefObject } from "preact";
import { invoke } from "@tauri-apps/api/core";
import { emitTo, listen } from "@tauri-apps/api/event";
import { looksLikeAddress, type Row } from "../suggest/rows";

type HistoryMatch = { url: string; title: string; favicon: string; bookmark: boolean };

/** Wait for a pause in typing before asking. */
const DEBOUNCE_MS = 120;

/**
 * The address bar's suggestion list. Rows are built here and sent straight to the
 * `suggest` webview, which Rust places under the address bar.
 */
export function useSuggestions(inputRef: RefObject<HTMLInputElement>) {
  const [rows, setRows] = useState<Row[]>([]);
  const [selected, setSelected] = useState(0);
  // Bumped by every query and by hide(): answers for an older number are dropped.
  const seq = useRef(0);
  const timer = useRef<number | undefined>(undefined);

  useEffect(() => {
    if (rows.length) emitTo("suggest", "suggest-rows", { rows, selected }).catch(console.error);
  }, [rows, selected]);

  // A row was clicked in the list webview; Rust already hid it.
  useEffect(() => {
    const un = listen("suggest-picked", () => {
      seq.current++;
      window.clearTimeout(timer.current);
      setRows([]);
    });
    return () => {
      un.then((fn) => fn());
    };
  }, []);

  const show = (next: Row[]) => {
    const box = inputRef.current?.getBoundingClientRect();
    if (!box) return;
    setRows(next);
    invoke("suggest_show", {
      x: box.left,
      y: box.bottom + 4,
      width: box.width,
      rows: next.length,
    }).catch(console.error);
  };

  const hide = () => {
    seq.current++;
    window.clearTimeout(timer.current);
    setRows([]);
    invoke("suggest_hide").catch(console.error);
  };

  const query = async (value: string) => {
    const q = value.trim();
    const id = ++seq.current;
    if (!q) return hide();

    const input: Row = { kind: "input", text: q, isAddress: looksLikeAddress(q) };
    const history = await invoke<HistoryMatch[]>("suggest_history", { query: q }).catch(
      () => [] as HistoryMatch[],
    );
    if (id !== seq.current) return;
    const base: Row[] = [input, ...history.map((h) => ({ kind: "history" as const, ...h }))];
    setSelected(0);
    show(base);

    // Slower (network): added below the history rows when it arrives.
    const search = await invoke<string[]>("suggest_search", { query: q }).catch(() => [] as string[]);
    if (id !== seq.current) return;
    const extra = search
      .filter((s) => s.toLowerCase() !== q.toLowerCase())
      .map((text) => ({ kind: "search" as const, text }));
    if (extra.length) show([...base, ...extra]);
  };

  return {
    open: rows.length > 0,
    hide,
    onInput(value: string) {
      window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => query(value), DEBOUNCE_MS);
    },
    /** Moves the highlight; false when there's no list to move in. */
    move(delta: number) {
      if (!rows.length) return false;
      setSelected((s) => (s + delta + rows.length) % rows.length);
      return true;
    },
    /** The highlighted row, unless it's the first one: that one is whatever is typed now. */
    picked(): Row | null {
      return selected > 0 ? rows[selected] ?? null : null;
    },
  };
}
