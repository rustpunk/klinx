import type { Counted } from "./api";
import type { Filter } from "./Details";
import { chosen, count } from "./words";

/** Which records the numbers are about, with the way back to all of them. It
 * keeps its place without a choice, so that a click moves nothing. */
export function Choice({ filters, stages, hint, onRemove, onClear }: { filters: Filter[]; stages?: Counted[]; hint: boolean; onRemove: (filter: Filter) => void; onClear: () => void }) {
  if (!filters.length) return hint ? <p className="picked-out">All records are shown. Choose a number to see only those records.</p> : null;
  const found = stages && chosen(stages);
  const several = filters.length > 1;
  const says = !stages
    ? "Finding the records"
    : !found
      ? "Showing only some records"
      : found.shown
        ? `Showing ${count(found.shown)} of ${count(found.total)} ${found.total === 1 ? "record" : "records"}`
        : `No records fit${several ? " all of these" : ""}`;
  const [first] = filters;
  return (
    <div role="group" aria-label="Chosen records" className="picked-out on">
      <p role="status">
        <strong>{says}:</strong> {!several && first.label}
      </p>
      {several &&
        filters.map((f) => (
          <button key={f.id} className="chip" aria-label={`Stop showing only ${f.label}`} onClick={() => onRemove(f)}>
            {f.label} <span aria-hidden="true">×</span>
          </button>
        ))}
      <button onClick={onClear}>Show all</button>
    </div>
  );
}
