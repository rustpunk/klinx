// Start a pipeline from a file, before there is a file for the pipeline.
import { useEffect, useRef } from "react";
import type { Opened } from "./host";
import { PickCsv } from "./PickCsv";
import { starter, stepName } from "./start";
import type { Given } from "./start";

export type Started = { name: string; opened: Opened; inputs: { [stage: string]: Given } };

/** Tests need a pipeline that the session has opened, so a new one is tested in its place. */
export function NewPipeline({ from, dirty, onStart, onClose }: { from: Opened; dirty: boolean; onStart: (started: Started) => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => dialog.current?.showModal(), []);
  return (
    <dialog ref={dialog} aria-labelledby="new-pipeline" onClose={onClose}>
      <div className="row">
        <h2 id="new-pipeline" className="grow">
          New pipeline
        </h2>
        <button onClick={() => dialog.current?.close()}>Close</button>
      </div>
      <p>Start with a CSV file whose first row names the columns. You get a pipeline that reads the file and writes every record. Then add steps in between.</p>
      <p className="hint">Klinx suggests what each column holds, such as text, numbers or dates. You can change that. The file is used for tests only.</p>
      {dirty && <p>Your draft is not saved. Save it first, or it will be lost.</p>}
      <div className="row">
        <PickCsv
          primary
          label="Choose a CSV file"
          onPick={(file, csv, given) => {
            const name = stepName(file);
            const document = { ...from.document, text: starter(file, csv) };
            onStart({ name: `${name}.yaml`, opened: { ...from, document, history: false, debug_inputs: [] }, inputs: { [name]: given } });
          }}
        />
      </div>
    </dialog>
  );
}
