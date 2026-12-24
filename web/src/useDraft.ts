import { useCallback, useRef, useState } from "react";

/** One history for typed and form changes. Quick typing is one step. */
export function useDraft(saved: string) {
  const [state, setState] = useState({ past: [] as string[], now: saved, future: [] as string[] });
  const typed = useRef(0);
  const put = useCallback((next: string, typing = false) => {
    const join = typing && Date.now() - typed.current < 900;
    typed.current = typing ? Date.now() : 0;
    setState((s) =>
      next === s.now ? s : { past: join && s.past.length ? s.past : [...s.past.slice(-199), s.now], now: next, future: [] },
    );
  }, []);
  const undo = useCallback(() => {
    typed.current = 0;
    setState((s) => (s.past.length ? { past: s.past.slice(0, -1), now: s.past.at(-1)!, future: [s.now, ...s.future] } : s));
  }, []);
  const redo = useCallback(() => {
    typed.current = 0;
    setState((s) => (s.future.length ? { past: [...s.past, s.now], now: s.future[0], future: s.future.slice(1) } : s));
  }, []);
  return { ...state, put, undo, redo };
}
