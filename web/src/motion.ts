// Movement that shows where something went. None of it carries a meaning alone.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import { flushSync } from "react-dom";

/** The system asks for less motion. */
export const calm = () => matchMedia("(prefers-reduced-motion: reduce)").matches;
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

const NUMBER = /\d[\d,]*/g;
const amounts = (text: string) => text.match(NUMBER)?.map((n) => Number(n.replaceAll(",", ""))) ?? [];
const COUNTING = 300;
const SLIDING = 340;

/** A text whose numbers run from their last value to the new one. Texts that change together end together. */
export function Counting({ children: text }: { children: string }) {
  const [now, setNow] = useState(text);
  const seen = useRef(text);
  useLayoutEffect(() => {
    const [from, to] = [amounts(seen.current), amounts(text)];
    const other = seen.current.replace(NUMBER, "#") !== text.replace(NUMBER, "#");
    const put = (next: string) => {
      seen.current = next;
      setNow(next);
    };
    if (other || calm() || from.every((n, i) => n === to[i])) return put(text);
    const clock = () => Number(document.timeline.currentTime);
    const began = clock();
    let frame = 0;
    const step = () => {
      const t = Math.min(1, (clock() - began) / COUNTING);
      let i = 0;
      const between = () => {
        const [a, b] = [from[i], to[i++]];
        return Math.round(b - (b - a) * (1 - t) ** 3).toLocaleString("en-US");
      };
      put(t === 1 ? text : text.replace(NUMBER, between));
      if (t < 1) frame = requestAnimationFrame(step);
    };
    step();
    return () => cancelAnimationFrame(frame);
  }, [text]);
  return now;
}

/** Lets rows that a choice moved slide from where they were on the screen.
 *  `hold` is called before the change and `slide` after it, once the page has
 *  scrolled. `moved` gets how far each row still is from its place. */
export function useSlide(rows: () => HTMLElement[], moved: (by: number[]) => void) {
  const held = useRef<Map<HTMLElement, number>>(undefined);
  const frame = useRef(0);
  const put = (all: HTMLElement[], by: number[]) => {
    all.forEach((row, i) => (row.style.transform = by[i] ? `translateY(${by[i]}px)` : ""));
    moved(by);
  };
  useEffect(() => () => cancelAnimationFrame(frame.current), []);
  return {
    hold: () => void (held.current = calm() ? undefined : new Map(rows().map((row) => [row, row.getBoundingClientRect().top]))),
    /** Rows are at their place, so that they can be measured. */
    settle: () => {
      if (!frame.current) return;
      cancelAnimationFrame(frame.current);
      frame.current = 0;
      put(rows(), []);
    },
    slide: () => {
      const was = held.current;
      held.current = undefined;
      const all = rows();
      const far = all.map((row) => (was?.get(row) ?? row.getBoundingClientRect().top) - row.getBoundingClientRect().top);
      if (far.every((d) => Math.abs(d) < 1)) return;
      const began = performance.now();
      const step = (now: number) => {
        const t = Math.min(1, Math.max(0, now - began) / SLIDING);
        const by = t < 1 ? far.map((d) => d * (1 - t) ** 3) : [];
        // In the same picture as the rows, so that nothing trails behind them.
        if (t) flushSync(() => put(all, by));
        else put(all, by);
        frame.current = t < 1 ? requestAnimationFrame(step) : 0;
      };
      step(began);
    },
  };
}

/** Lights up an element for a moment, because what it says was changed by an edit. */
export const light = (el: Element) => void (calm() || el.animate([{ background: "var(--draft-tint)" }, { background: "var(--draft-tint)", offset: 0.35 }, { background: "transparent" }], { duration: 1800, easing: "ease-out" }));
