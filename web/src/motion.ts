// Movement that shows where something went. None of it carries a meaning alone.
import { useLayoutEffect, useRef } from "react";
import type { RefObject } from "react";

const calm = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
const EASE = "cubic-bezier(.23, 1, .32, 1)";

/** Rows marked with `data-row` move from where they were to where they are, each time `key` changes. */
export function useGlide(box: RefObject<HTMLElement | null>, key: string) {
  const was = useRef<Map<string, number>>(undefined);
  useLayoutEffect(() => {
    const rows = [...(box.current?.querySelectorAll<HTMLElement>("[data-row]") ?? [])];
    // Unlike what is seen of a row, its offset is not that of a movement under way.
    const now = new Map(rows.map((r) => [r.dataset.row!, r.offsetTop]));
    const before = was.current;
    was.current = now;
    if (!before || calm()) return;
    for (const r of rows) {
      const from = before.get(r.dataset.row!);
      const by = from === undefined ? undefined : from - r.offsetTop;
      if (by === undefined) r.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 200, easing: EASE });
      else if (by) r.animate([{ transform: `translateY(${by}px)` }, { transform: "none" }], { duration: 260, easing: EASE });
    }
  }, [box, key]);
}
