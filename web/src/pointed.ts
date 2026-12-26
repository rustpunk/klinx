// What the pointer or the keyboard is on: a journey, or the records of one
// number of a step. The lines and the journeys of those records stand out.
import { useSyncExternalStore } from "react";
import type { FocusEvent, PointerEvent } from "react";
import type { Journey } from "./api";

export type Pointed = { journey: string } | { stage: string; outcome: string };

let pointed: Pointed | undefined;
const heard = new Set<() => void>();
const point = (at?: Pointed) => {
  if (at === pointed) return;
  pointed = at;
  heard.forEach((changed) => changed());
};
const listen = (changed: () => void) => {
  heard.add(changed);
  return () => void heard.delete(changed);
};

export const usePointed = () => useSyncExternalStore(listen, () => pointed);

/** Whether the records of a journey are among those pointed at. */
export const fits = (at: Pointed, j: Journey) => ("journey" in at ? j.key === at.journey : j.way.some(([stage, outcome]) => stage === at.stage && outcome === at.outcome));

/** Makes an element one to point at. A touch chooses at once, so it does not count. */
export const pointing = (at: Pointed) => ({
  onPointerEnter: (e: PointerEvent) => e.pointerType === "mouse" && point(at),
  onPointerLeave: () => point(),
  // A click also moves the focus, but the pointer says more than that.
  onFocus: (e: FocusEvent<HTMLElement>) => e.target.matches(":focus-visible") && point(at),
  onBlur: () => point(),
});
