import { useState } from "react";
import { MOST_BYTES, readCsv, textOf } from "./start";
import type { Csv, Given } from "./start";

/** Takes one CSV file, reads its columns, and hands both on. */
export function PickCsv({ label, primary, onPick }: { label: string; primary?: boolean; onPick: (file: string, csv: Csv, given: Given) => void }) {
  const [problem, setProblem] = useState("");
  const load = async (file?: File) => {
    if (!file) return;
    if (file.size > MOST_BYTES) return setProblem("Choose a file smaller than 24 MB.");
    try {
      const text = await textOf(file);
      const csv = readCsv(file.name, text);
      setProblem("");
      onPick(file.name, csv, { name: file.name, data: { files: [{ name: file.name, modified: Math.max(0, file.lastModified), text }] } });
    } catch (e) {
      setProblem((e as Error).message);
    }
  };
  return (
    <>
      <label className={primary ? "button primary" : "button"}>
        {label}
        <input
          type="file"
          accept=".csv,.tsv,.txt,text/csv"
          className="visually-hidden"
          onChange={(e) => {
            void load(e.target.files?.[0]);
            // The same file can be chosen again after it was corrected.
            e.target.value = "";
          }}
        />
      </label>
      {problem && (
        <span role="alert" className="problem-text">
          {problem}
        </span>
      )}
    </>
  );
}
