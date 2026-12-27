// Start a pipeline from a file, before there is a file for the pipeline.
import { useEffect, useRef, useState } from "react";
import type { Opened } from "./host";
import { PickFile } from "./PickFile";
import { sharedFields, starter, stepName } from "./start";
import type { Given } from "./start";
import { Pick } from "./parts";
import type { Shared } from "./schemas";

export type Started = { name: string; opened: Opened; inputs: { [stage: string]: Given } };

/** Tests need a pipeline that the session has opened, so a new one is tested in its place. */
export function NewPipeline({ from, dirty, shared, onStart, onClose }: { from: Opened; dirty: boolean; shared?: Shared; onStart: (started: Started) => void; onClose: () => void }) {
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
      <p>Start with a file of the kind that you want to read. You get a pipeline that reads the file and writes every record. Then add steps in between.</p>
      <p className="hint">It can be CSV, JSON, XML, text in columns, X12, EDIFACT, HL7 or SWIFT. The first row of a CSV file must name its columns, unless the rows are of several kinds.</p>
      <p className="hint">Klinx suggests what each column holds, such as text, numbers or dates. You can change that. The file is used for tests only.</p>
      {dirty && <p>Your draft is not saved. Save it first, or it will be lost.</p>}
      <div className="row">
        <PickFile
          primary
          label="Choose a file"
          onPick={(file, layout, given) => {
            const name = stepName(file);
            const document = { ...from.document, text: starter(file, layout) };
            onStart({ name: `${name}.yaml`, opened: { ...from, document, history: false, debug_inputs: [] }, inputs: { [name]: given } });
          }}
        />
      </div>
      {shared && shared.places.length > 0 && <NewList shared={shared} />}
    </dialog>
  );
}

/** Start a list of fields that several pipelines can use. */
function NewList({ shared }: { shared: Shared }) {
  const [place, setPlace] = useState("");
  const [problem, setProblem] = useState("");
  const to = shared.places.includes(place) ? place : shared.places[0];
  return (
    <div className="stack tight">
      <h3>Or a list of fields to share</h3>
      <p>Pipelines that read the same kind of file can share one list of its fields. A change to the list then applies to all of them.</p>
      {shared.places.length > 1 && (
        <label className="row">
          <span className="line-label">Save it in</span>
          <Pick label="Save the list in" value={to} options={shared.places} onChange={setPlace} code />
        </label>
      )}
      <div className="row">
        <PickFile
          label="Take the fields from a file"
          onPick={(_, layout) => {
            if (layout.kinds) return setProblem("A list to share holds the fields of one kind of record. Choose a file with one kind, or start a pipeline from this one.");
            setProblem("");
            shared.create(to, sharedFields(layout)).then(
              () => shared.open(to),
              (e: Error) => setProblem(e.message),
            );
          }}
        />
      </div>
      {problem && (
        <span role="alert" className="problem-text">
          {problem}
        </span>
      )}
    </div>
  );
}
