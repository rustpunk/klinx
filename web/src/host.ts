// Where pipelines come from: the bundled demo, or a signed-in workspace.
import { Failed, again, full, patient, post } from "./api";
import type { Channel, ChannelPage, ChannelTurn, Clause, Compiled, Document, Id, Ref, Refused, Sample, SchemaCheck, Trial } from "./api";
import type { Schemas } from "./schemas";
import type { View } from "./views";

export type Opened = {
  document: Document;
  target: string;
  inputs_revision: string;
  role: string;
  git_ref?: Ref | null;
  history?: boolean;
  github?: boolean;
  /** The server can check out a GitHub repository. */
  clone?: boolean;
  tangled_clone?: boolean;
  /** Test runs are allowed for this pipeline. */
  tests?: boolean;
  /** Its workspace may have channels. */
  channels?: boolean;
  /** Show and test it as it runs for this one. */
  channel?: string;
  /** A draft of the file in which that one changes this pipeline. */
  channel_text?: string;
  /** Channels can be changed and added here. */
  edit_channels?: boolean;
  provider?: string;
  browse?: boolean;
  repository?: string | null;
  /** Stays the same for the same person and files, unlike the workspace. */
  place?: string;
  /** What this person saved for the table. Null if the server could not read
   * it, and absent where the browser keeps it. */
  views?: View[] | null;
  /** Where the files that a pipeline names are, in a linked repository. */
  workspace_folder?: string;
  /** Assigned test data: its id, file name and source stage. */
  debug_inputs?: [string, string, string][];
};

export type Version = { oid: string; committed_at: number; subject?: string | null };

/** Files as they are here. A browser does not tell which folder they are in. */
export type Sent = {
  name: string;
  modified: number;
  text: string;
  /** Each character of the text is one byte of the file. */
  latin1?: boolean;
};
export type Data = { files: Sent[] } | { assigned: string };

export type Host = {
  demo: boolean;
  compile: (from: Opened, text: string, schemas: Schemas, signal: AbortSignal) => Promise<Compiled>;
  /** The text of a shared list of fields, or null if there is none here. */
  schema: (from: Opened, path: string) => Promise<string | null>;
  /** The text of a file of shared steps, or null if there is none here. */
  steps: (from: Opened, path: string) => Promise<string | null>;
  /** What a draft of a list does to each pipeline that uses it, with drafts of
   * some of those, and the new names of fields. */
  check: (from: Opened, draft: { text: string; pipelines: { path: string; text: string }[]; renames: [string, string][] }, signal: AbortSignal) => Promise<SchemaCheck>;
  channels: (from: Opened, query: ChannelQuery, signal?: AbortSignal) => Promise<ChannelPage>;
  /** Compile a draft for the next few of the channels that a search finds. */
  checkChannels: (from: Opened, text: string, schemas: Schemas, query: ChannelQuery, signal: AbortSignal) => Promise<ChannelTurn>;
  channel: (from: Opened, id: string) => Promise<Channel>;
  saveChannel: (from: Opened, id: string, text: string, hash: string | null) => Promise<unknown>;
  createChannel: (from: Opened, id: string, labels: [string, string][]) => Promise<unknown>;
  start: (
    from: Opened,
    text: string,
    inputs: { [stage: string]: Data },
    schemas: Schemas,
    signal: AbortSignal,
  ) => Promise<Trial | Refused>;
  /** Run a draft that is still being written, for a few records of one step. */
  sample: (from: Opened, text: string, inputs: { [stage: string]: Data }, schemas: Schemas, step: string, signal: AbortSignal) => Promise<{ sample: Sample } | Refused>;
  versions: (id: Id) => Promise<Version[]>;
  version: (id: Id, revision: string) => Promise<string>;
  ask: <T>(id: Id, trial: string, ask: unknown, only: Clause[], signal?: AbortSignal) => Promise<T>;
  /** The same, but asking about what one call of shared steps did. */
  within: (calls: string[]) => Host;
};

/** Which channels, by words in a name or label, and by what they change. */
export type ChannelQuery = { words: string; place?: string; value?: string; after?: string };

let revision = 0;

/** `files` are the shared steps of the demo, which has no workspace to ask. */
export function host(demo: boolean, files: Schemas = {}, calls: string[] = []): Host {
  const at = demo ? "demo/" : "";
  // The demo saves nothing, so its requests can be repeated.
  const ask = demo ? again : post;
  return {
    demo,
    compile: (from, text, schemas, signal) =>
      ask(
        `${at}compile`,
        {
          identity: {
            document: from.document.id,
            draft_revision: String(++revision),
            inputs_revision: from.inputs_revision,
            target: from.target,
            channel: from.channel ?? null,
          },
          text,
          schemas,
          channel_text: from.channel_text,
        },
        signal,
      ),
    schema: async (from, path) => {
      if (demo) return null;
      const { documents } = await post<{ documents: Document[] }>("schemas", { document: from.document.id, git_ref: from.git_ref ?? undefined, paths: [path] });
      return documents[0]?.text ?? null;
    },
    steps: async (from, path) => {
      if (demo) return files[path] ?? null;
      const documents = await post<Document[]>("composition/saved", { document: from.document.id, git_ref: from.git_ref ?? undefined, paths: [path] });
      return documents[0]?.text ?? null;
    },
    check: ({ document, git_ref }, draft, signal) => post("schema-check", { document: document.id, git_ref: git_ref ?? undefined, path: document.id.path, ...draft }, signal),
    // Reading thousands of channels for the first time keeps the server busy.
    channels: ({ document, git_ref }, query, signal) => patient(() => post("channels", { document: document.id, git_ref: git_ref ?? undefined, query }, signal)),
    checkChannels: ({ document }, text, schemas, query, signal) => post("channel-check", { document: document.id, text, schemas, query }, signal),
    channel: ({ document, git_ref }, id) => patient(() => post("channel", { document: document.id, git_ref: git_ref ?? undefined, id })),
    saveChannel: ({ document }, id, text, hash) => post("channel-save", { document: document.id, id, text, expected: hash === null ? "create" : { match: hash } }),
    createChannel: ({ document }, id, labels) => post("channel-create", { document: document.id, id, labels }),
    start: ({ document, channel, channel_text }, text, inputs, schemas, signal) =>
      // Everybody's tests take turns. One that failed is not repeated.
      patient(() => ask(`${at}trial/start`, { document: document.id, text, inputs, schemas, channel, channel_text }, signal), full),
    sample: ({ document, channel, channel_text }, text, inputs, schemas, sample, signal) =>
      // The test of the draft itself can be using the places for tests.
      patient(() => ask(`${at}trial/start`, { document: document.id, text, inputs, schemas, channel, channel_text, sample }, signal), full),
    versions: (document) => post<{ details: Version[] }>("git/history", { document }).then((r) => r.details),
    version: (document, revision) => post<{ text: string }>("git/version", { document, revision }).then((r) => r.text),
    ask: (document, trial, question, only, signal) =>
      ask(`${at}trial/ask`, { document, trial, within: calls, ask: question, only }, signal),
    within: (calls) => host(demo, files, calls),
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
