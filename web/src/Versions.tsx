import { useEffect, useState } from "react";
import { explain } from "./host";
import type { Host, Opened, Version } from "./host";
import { Pick } from "./parts";

export type Earlier = { oid: string; text: string; label: string };

const day = new Intl.DateTimeFormat("en-US", { dateStyle: "medium", timeStyle: "short" });
const when = (v: Version) => day.format(new Date(v.committed_at * 1000));
const shown = (v: Version) => (v.subject ? `${when(v)}, ${v.subject}` : when(v));

/** Choose what the draft is compared with. */
export function Versions({ host, opened, value, onChange }: { host: Host; opened: Opened; value?: Earlier; onChange: (value?: Earlier) => void }) {
  const [all, setAll] = useState<Version[]>();
  const [problem, setProblem] = useState("");
  const { document, git_ref } = opened;
  const id = document.id;
  useEffect(() => {
    host
      .versions(id)
      .then(setAll)
      .catch((e) => setProblem(explain(e)));
  }, [host, id, git_ref?.head]);
  if (problem) return <p className="hint">Earlier versions could not be listed. {problem}</p>;
  if (!all?.length) return null;
  return (
    <label className="row">
      Compare with
      <Pick
        label="Compare with"
        value={value?.oid ?? ""}
        options={[["", "the saved version"], ...all.map((v) => [v.oid, shown(v)] as const)]}
        onChange={(oid) => {
          const version = all.find((v) => v.oid === oid);
          if (!version) return onChange(undefined);
          host
            .version(id, oid)
            .then((text) => onChange({ oid, text, label: `the version from ${when(version)}` }))
            .catch((e) => setProblem(explain(e)));
        }}
      />
    </label>
  );
}
