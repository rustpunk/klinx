// Where pipelines come from: the bundled demo, or a signed-in workspace.
import { Failed, post } from "./api";
import type { Clause, Compiled, Document, Id, Ref, Refused, Trial } from "./api";

export type Opened = {
  document: Document;
  target: string;
  inputs_revision: string;
  role: string;
  git_ref?: Ref | null;
  history?: boolean;
  browse?: boolean;
  repository?: string | null;
  /** Assigned test data: its id, file name and source stage. */
  debug_inputs?: [string, string, string][];
};

export type Data = { text: string } | { assigned: string };

export type Host = {
  demo: boolean;
  compile: (from: Opened, text: string, signal: AbortSignal) => Promise<Compiled>;
  start: (
    id: Id,
    text: string,
    inputs: { [stage: string]: Data },
    signal: AbortSignal,
  ) => Promise<Trial | Refused>;
  ask: <T>(id: Id, trial: string, ask: unknown, only: Clause[], signal?: AbortSignal) => Promise<T>;
};

let revision = 0;

export function host(demo: boolean): Host {
  const at = demo ? "demo/" : "";
  return {
    demo,
    compile: (from, text, signal) =>
      post(
        `${at}compile`,
        {
          identity: {
            document: from.document.id,
            draft_revision: String(++revision),
            inputs_revision: from.inputs_revision,
            target: from.target,
            channel: null,
          },
          text,
        },
        signal,
      ),
    start: (document, text, inputs, signal) =>
      post(`${at}trial/start`, { document, text, inputs }, signal),
    ask: (document, trial, ask, only, signal) =>
      post(`${at}trial/ask`, { document, trial, ask, only }, signal),
  };
}

export function explain(error: unknown): string {
  if (!(error instanceof Failed)) return "The server could not be reached. Check your connection and try again.";
  switch (error.status) {
    case 401:
      return "Your session has ended. Sign in again.";
    case 403:
      return "You do not have access to do this.";
    case 409:
      return "The file changed since you opened it.";
    case 503:
      return "The server is busy. Try again in a moment.";
  }
  return "The server did not accept this request.";
}
