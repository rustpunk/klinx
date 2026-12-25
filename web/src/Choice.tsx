import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { Counted } from "./api";
import type { Filter } from "./Details";
import { chosen, count } from "./words";

/** Which records the numbers are about, with the way back to all of them. With
 * `hint` it keeps its place without a choice, so that it moves nothing when it comes. */
export function Choice({ filters, stages, copies, failed, hint, onRemove, onClear }: { filters: Filter[]; stages?: Counted[]; copies: Set<string>; failed: boolean; hint: boolean; onRemove: (filter: Filter) => void; onClear: () => void }) {
  const bar = useRef<HTMLDivElement>(null);
  const all = useRef<HTMLParagraphElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const [cleared, setCleared] = useState(false);
  const fewer = useRef(false);
  const any = filters.length > 0;
  // What is scrolled to must stop below the bar, however high that is.
  useLayoutEffect(() => {
    if (!bar.current) return;
    const root = document.documentElement.style;
    const watch = new ResizeObserver(([entry]) => root.setProperty("--picked-out", `${Math.ceil(entry.borderBoxSize[0].blockSize)}px`));
    watch.observe(bar.current);
    return () => {
      watch.disconnect();
      root.removeProperty("--picked-out");
    };
  }, [any]);
  // The button that was pressed is gone, so the keyboard goes on from here.
  useEffect(() => {
    if (any) setCleared(false);
    else if (cleared) all.current?.focus();
  }, [any]);
  // The same goes for a condition that was removed.
  useEffect(() => {
    if (fewer.current) back.current?.focus();
    fewer.current = false;
  }, [filters.length]);

  if (!any)
    return hint || cleared ? (
      <p ref={all} tabIndex={-1} className="picked-out">
        All records are shown.{hint && " Choose a number to see only those records."}
      </p>
    ) : null;
  const found = stages && chosen(stages, filters.map((f) => f.clause.stage), copies, failed);
  const several = filters.length > 1;
  const unfinished = failed && filters.some((f) => !stages?.find((s) => s.name === f.clause.stage)?.outcomes.some((o) => o.total));
  const says = !stages
    ? "Finding the records"
    : !found
      ? "Showing only some records"
      : found.shown
        ? `Showing ${count(found.shown)} of ${count(found.total)} ${found.total === 1 ? "record" : "records"}`
        : unfinished
          ? "The run failed before this was finished"
          : `No records fit${several ? " all of these" : ""}`;
  return (
    <div ref={bar} role="group" aria-label="Chosen records" className="picked-out on">
      <p role="status" title={several ? undefined : filters[0].label}>
        <strong>{says}:</strong> {!several && filters[0].label}
      </p>
      <button
        ref={back}
        onClick={() => {
          setCleared(true);
          onClear();
        }}
      >
        Show all
      </button>
      {several && (
        <div className="chips">
          {filters.map((f) => (
            <button
              key={f.id}
              className="chip"
              aria-label={`Stop showing only ${f.label}`}
              onClick={() => {
                fewer.current = true;
                onRemove(f);
              }}
            >
              {f.label} <span aria-hidden="true">×</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
