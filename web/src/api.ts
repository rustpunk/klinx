// The server's JSON interface. Every request names the document it is about,
// and the server checks access to it again each time.
export type Id = { workspace: string; path: string };
export type Ref = { branch: string; head: string };
export type Document = { id: Id; text: string; hash?: string; content_hash?: string };

export class Failed extends Error {
  constructor(public status: number, public body: unknown) {
    super(`request failed (${status})`);
  }
}

export const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** The test did not begin, because too many others wait. */
export const full = (error: Failed) => error.status === 503 && (error.body as { kind?: string } | undefined)?.kind === "busy";

/** Ask again while the server is busy with other work, for some seconds. */
export async function patient<T>(ask: () => Promise<T>, busy = (error: Failed) => error.status === 503): Promise<T> {
  for (let tries = 1; ; tries++) {
    try {
      return await ask();
    } catch (e) {
      if (!(e instanceof Failed && busy(e)) || tries === 40) throw e;
    }
    await sleep(500);
  }
}

export async function post<T>(path: string, body: unknown = {}, signal?: AbortSignal): Promise<T> {
  const response = await fetch(`/api/v1/${path}`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-klinx": "1" },
    body: JSON.stringify(body),
    credentials: "same-origin",
    signal,
  });
  if (!response.ok) throw new Failed(response.status, await response.json().catch(() => undefined));
  // Some replies are empty. One that is cancelled or cut short is not: it throws.
  const answer = await response.text();
  return (answer ? JSON.parse(answer) : undefined) as T;
}

/** Ask again if the connection was cut, as when the demo gets a new release.
 * Only for questions, because the first one may have been answered. */
export async function again<T>(path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
  for (let tries = 1; ; tries++) {
    try {
      return await post<T>(path, body, signal);
    } catch (e) {
      // A proxy says so in its own way when nothing answered it.
      const cut = e instanceof Failed ? e.status === 502 || e.status >= 520 : e instanceof TypeError;
      if (!cut || tries === 3) throw e;
    }
    await sleep(500);
  }
}

/** A value as the engine produced it. Numbers keep all their digits. */
export type Cell =
  | null
  | string
  | { n: string }
  | { b: boolean }
  | { j: string }
  | { missing: true };

export type Outcome = {
  key: string;
  kind:
    | "read"
    | "passed"
    | "to"
    | "matched"
    | "unmatched"
    | "left_out"
    | "stopped"
    | "groups"
    | "written"
    /** Nothing is wrong with it, but another record of its correlation group failed. */
    | "held";
  port?: string;
  reason?: "filter" | "repeat" | "no_match" | "unsorted" | "unstated";
  category?: string;
  field?: string;
  ends: boolean;
  /** Of stopped records, how many a run would write to an errors file. */
  listed?: number;
  total: number;
  shown: number;
  /** Of those shown, how many are held back here or later. Absent for none. */
  held?: number;
};

export type Counted = {
  name: string;
  kind: string;
  inputs: { stage: string; port: string | null; lookup: boolean }[];
  group_by: string[];
  received: number;
  out: number;
  outcomes: Outcome[];
  fields: { name: string; new: boolean }[];
  /** Its expression has rules that can leave records out. */
  selects: boolean;
  /** Records can be followed from the stage before. */
  traced: boolean;
  /** Everything this stage does could be counted. */
  seen: boolean;
  /** Why another run over the same data can give other records here. */
  varies: Varies;
  /** It goes by the time or an id of the run, so a later run can give other records. */
  by_time: boolean;
  /** False when the conditions asked for cannot be answered at this stage. */
  followed?: boolean;
  /** Its records are only looked up by others. */
  supply: boolean;
  /** Records may have gone on from here without a match, and it is not known which. */
  unsaid: boolean;
  /** What became of the step itself. `stopped` was at work when another ended the run. */
  state: "never" | "finished" | "failed" | "stopped";
  /** Shared steps whose outputs all get the records of the first one. */
  mixed: boolean;
  /** Records in totals that go on although the records themselves are held back. */
  counts_held?: number;
};

/** Records that went the same way. */
export type Journey = {
  key: string;
  /** A source, or a stage that makes new records, such as the rows of its groups. */
  start: string;
  count: number;
  /** Some did not find a match, or stopped. */
  trouble: boolean;
  /** Nothing can have gone wrong that the way does not tell. */
  sure: boolean;
  /** Each stage they came to and the outcome there, or null where only that they came is known. */
  way: [string, string | null][];
  /** How many fit the conditions, if that is known. */
  shown: number | null;
};
export type Journeys = {
  /** The number of journeys, of which the most telling are listed. */
  all: number;
  /** Those of records that a source read, and not of groups. */
  read: number;
  list: Journey[];
};
/** What became of the records of the sources, followed through groups too. */
export type Ends = {
  records: number;
  /** Reached an output, themselves or in a group. */
  through: number;
  /** Of those, the ones without a match on their way. */
  unmatched: number;
  /** Not known to have reached one, because they cannot be followed that far. */
  lost: number;
  /** Held back with a record that failed. Absent for none. */
  held?: number;
  /** Some record or group was rejected at some step. */
  stopped: boolean;
  /** Nothing went wrong with any record at any step, and that is certain. */
  clean: boolean;
};

/** Why two runs over the same data can differ, if they can. */
export type Varies = "total" | "order" | "time" | null;
export type Totals = {
  stages: Counted[];
  /** Null when the run failed, or there are too many to tell apart. */
  journeys: Journeys | null;
  /** Null when the run failed. */
  ends: Ends | null;
  failure: string | null;
  /** Why another run can reject other records, or fail where this one did not. */
  varies: Varies;
  errors: number;
  /** Null when no source has a correlation key, or the run does not tell. */
  correlation?: Correlation | null;
};

/** The correlation groups of one source: records that are written together or not at all. */
export type Keyed = {
  source: string;
  fields: string[];
  records: number;
  groups: number;
  /** Records without any value for the key. Each is a group of its own. */
  alone: number;
  lost: number;
  failed: number;
  held: number;
  /** The records of the largest group. */
  largest: number;
  /** How many groups have so many records. The last can stand for all larger ones too. */
  sizes: { size: number; groups: number; lost: number; more?: boolean }[];
};
/** Why groups of one source are lost, and what that costs. */
export type Loss = Omit<Errors["kinds"][number], "count"> & {
  source: string;
  groups: number;
  failed: number;
  held: number;
  /** How many different values it was reported for, of which the most costly are listed. */
  distinct: number;
  values: { value: string; groups: number; held: number }[];
};
export type Correlation = { sources: Keyed[]; causes: Loss[] };
/** A correlation group, as the engine tells it: by its source and the values of its key there. */
export type Group = { source: string; values: Cell[]; size: number; failed: number; held: number; alone: boolean; /** What it was lost for first. */ cause: Fault | null };
/** The failure of a record, at this stage or another. */
export type Fault = Pick<Stop, "stage" | "inside" | "reason" | "field" | "value" | "row" | "origin"> & { kind: number };
/** `first` is the place of its first record at the source, `here` the number of its records
 * at the stage asked about, and `also_in` the other sources that have a group with equal values. */
export type Listed = Group & { also_in: string[]; first: number; here?: number };
export type Listing = { total: number; failed: number; held: number; rows: Listed[] };
/** What a source would lose with other fields as its key. Null where that is not known. */
export type Cost = { groups: number; alone: number; failed: number; lost: number; held: number } | null;
export type Stop = {
  /** Absent when the engine does not say which of several splits failed. */
  stage: string | null;
  /** Where that step runs shared steps, the way to the one in there. */
  inside: string[];
  origin: string;
  row: number;
  reason: string;
  field: string;
  value: string;
  detail: string;
  /** False for a record rejected along with one that failed. */
  own: boolean;
};
/** The rows a run would write to its error files. */
export type Errors = {
  all: number;
  own: number;
  /** A file without a path stands for errors that would not be listed. */
  files: { path: string | null; rows: number }[];
  kinds: { id: number; stage: string | null; inside: string[]; reason: string; field: string; own: boolean; count: number }[];
  total: number;
  /** Why a real run would fail, which leaves its error files unfinished. */
  failure: string | null;
  varies: Varies;
  fields: string[];
  rows: (Stop & { id: number; at: { stage: string; record: number } | null; cells: Cell[] })[];
};
/** What a source read: its files in order, and the names of those it passed over.
 * The folder of the files is `guessed` where a pattern leaves it open. What an
 * `exclude` rules out, and whether a `regex` finds anything, can go `by_start`,
 * the way a run is started. Files
 * that are `tied` are ordered by an age that is the same for a browser. */
export type Used = { stage: string; kind: "yours" | "assigned"; name?: string; files: string[]; left_out: string[]; guessed?: boolean; by_start?: boolean; tied?: boolean };
export type Unfit = "several" | "none" | "folder" | "outside" | "created" | "age" | { missing: string[] } | { alike: string };
export type Trial = Totals & { trial: string; inputs: Used[] };
export type Refused = {
  refused: "limit" | "engine" | "unwritable" | "varies" | "too_large" | { source_count: string } | { names: string } | { invalid: string } | { channel: string } | { schema: { stage: string; path: string; detail: string | null } } | { shared: { missing: string } | { unreadable: { path: string; detail: string } } | { unfit: string | null } } | { missing_input: string } | { files: { stage: string; why: Unfit } } | { external: { stage: string | null; needs: "shared_steps" | "other_data" | "path" | "schema" | "rules" | "environment" } } | { together: { first: Stop; rejected: number; failure: string | null; varies: Varies } };
  /** Kept when the rejected records can still be listed. */
  trial?: string;
};

export type Test =
  | { outcome: string }
  | { record: number }
  | { journey: string }
  /** The values of the correlation key at this source. */
  | { group: string[] }
  /** Those of this source that failed for one kind of failure, and those held back with them. */
  | { lost: number }
  | { field: { name: string; op: "is" | "same" | "contains" | "above" | "below" | "empty"; value: string } };
export type Clause = { stage: string } & Test;

/** Where a record started: a source, or a step that makes new ones. It has the
 * same number at every step. For a source that is its row, as in the errors. */
export type From = { of: string; kind: string; number: number };
/** `id` is its place at the stage, for requests and never to be shown. */
export type Row = { id: number; from: From; outcome: string; cells: Cell[]; value?: string; detail?: string; listed?: boolean; group?: Group; /** Held back here or later. */ held?: boolean; /** It failed, here or elsewhere. */ failed?: Fault };
export type Rows = { total: number; of: number; fields: string[]; rows: Row[] };
/** Records asked for by where they started. `found` is how often one is at the
 * stage, of which the first few are listed, and `chosen` if it fits the conditions. */
export type Named = { fields: string[]; records: { found: number; chosen: boolean; rows: Row[] }[] };
/** `of` counts all records of the stage, whichever are chosen. */
export type Groups = { field: string | null; total: number; of: number; distinct: number; top: { value: Cell; count: number; bad?: number; of: number }[] };
/** What a field holds among the chosen records. `top` has every value of a field with few. */
export type Column = { field: string; distinct: number; empty: number; top?: { value: Cell; count: number }[] };
export type Columns = { total: number; columns: Column[] };
export type Record_ = {
  fields: string[];
  after: Row;
  members?: number;
  from?: string;
  before_fields?: string[];
  before?: Row;
};
/** A few records of one stage, from a run that was not kept. */
export type Sample = { stage: Counted; records: Record_[]; failure: string | null };
export type Followed = Record_ & { stage: string };
export type Effect = {
  stage: string;
  /** `time` when nothing but the fields in `timed` could differ. */
  change: "added" | "removed" | "count" | "values" | "unknown" | "uncounted" | "failed" | "time";
  /** Fields set here from the time or an id of the run, which are not compared. */
  timed?: string[];
  before?: number;
  after?: number;
  differ?: number;
  /** Where another number of records went a way, all of them counted. */
  ways?: { outcome: Outcome; before: number; after: number }[];
  examples?: Example[];
};
/** A record that a change affects, by its row at a source or the values of its
 * group. It came only before, or only after, where the other is missing. */
export type Example = {
  of: string;
  row?: number;
  group?: [string, Cell][];
  was?: Outcome;
  now?: Outcome;
  cells?: [string, Cell, Cell][];
  /** Other fields that differ. */
  more?: number;
  /** Its first fields, as it is now or as it was if it does not come any more. */
  record: [string, Cell][];
};

/** What a draft of a shared list of fields does to a pipeline that uses it. */
export type SchemaUse = {
  pipeline: string;
  steps: string[];
  /** What is wrong with the pipeline when it uses the saved list, or the draft. */
  was: string | null;
  now: string | null;
  /** It needs other files too, so neither was found out. */
  unchecked: boolean;
  /** As saved. */
  text: string;
  hash: string;
  /** The draft of it does the same, apart from the new names of fields. */
  kept: boolean | null;
};
/** A pipeline that is to be saved along with the list. */
export type Along = { path: string; expected: string; text: string };
export type SchemaCheck = { problem: string | null; uses: SchemaUse[]; partial: boolean };

export type Change = {
  place: string;
  value: string;
  /** Nothing that applies later can change it. */
  fixed?: boolean;
  /** It is set for all pipelines of the channel. */
  shared?: boolean;
};
/** One customer, site or account that runs pipelines with its own settings. */
export type Channel = { id: string; labels: [string, string][]; changes: Change[]; more: number; problem: string | null; inputs_revision: string;
  /** Its file for this pipeline, if it may be edited here. A null text means
   * that there is none yet. */
  file?: { path: string; target: string; text: string | null; hash: string | null } | null;
};
export type ChannelPage = {
  /** Null if the workspace file does not list the pipeline. */
  pipeline: string | null;
  total?: number;
  matched?: number;
  problems?: number;
  more?: boolean;
  channels?: { id: string; labels: [string, string][]; changes: Change[]; total: number; problem?: string }[];
  /** What the matching channels change, with their number. */
  places?: [string, number][];
  /** The values they have at the place asked for, with their number, and how
   * many other values there are. */
  values?: [string, number][];
  hidden_values?: number;
  /** Why no run starts in the whole workspace. */
  stopped?: string | null;
  /** How many entries Clinker accepts, if the workspace file has as many. */
  full?: number | null;
};
/** What is wrong for these channels, or worth knowing. The key is the same for
 * messages that differ only in the name of the channel. */
export type ChannelFinding = { kind: "fails" | "unsure" | "unused"; key: string; message: string; channels: string[] };
export type ChannelTurn = { total: number; checked: number; failed: number; unsure: number; findings: ChannelFinding[]; after: string | null; more: boolean };

export type Diagnostic = {
  message: string;
  severity: string;
  range?: { start: number; end: number } | null;
};
export type FieldEdge = {
  from_node: number;
  from_field: string;
  to_node: number;
  to_field: string;
  kind: string;
  precision?: "exact" | "approximate" | "unknown";
};
export type Compiled = {
  outcome: {
    state: string;
    view?: {
      stages: { id: string; label: string; kind: string; fields?: { name: string; ty: string; lineage_precision?: FieldEdge["precision"] }[] }[];
      field_edges: FieldEdge[];
      channel_provenance?: { channel: string; groups?: string[]; overrides: { key: string; layer: "group" | "channel" | "target"; source: string }[]; unknown?: string[] };
    };
  };
  diagnostics: Diagnostic[];
};
