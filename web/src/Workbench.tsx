import { Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { ReactNode } from "react";
import { Failed } from "./api";
import type { Along, Clause, Correlation, Counted, Followed, Record_, Refused, Trial, Unfit } from "./api";
import { ChannelCheck, useChannelCheck } from "./ChannelCheck";
import { FEW, alone, groupOf, keyOf, meeting, origins } from "./correlation";
import { GroupsAt, Overview } from "./Correlation";
import { ChooseChannel, ForChannel, useChannel } from "./Channels";
import { Changes, FieldsLens, Records } from "./Details";
import { Versions } from "./Versions";
import type { Earlier } from "./Versions";
import type { Filter } from "./Details";
import { freeName, insertSource } from "./edits";
import { fault, kindOf, namedAt, untold, waits } from "./faults";
import { fieldsSince } from "./fields";
import type { Try } from "./Formula";
import type { Edit } from "./edits";
import { Rejected } from "./Rejected";
import { StageForm } from "./StageForm";
import { Graph } from "./Graph";
import { Choice } from "./Choice";
import { JourneyBar } from "./Journeys";
import { readAt, trace, usedLater } from "./lineage";
import type { Named } from "./lineage";
import { namesField } from "./renames";
import type { Pin } from "./lineage";
import { Holo, Inside, LookInside, endings, find as findCall } from "./Inside";
import { explain } from "./host";
import type { Data, Host, Opened } from "./host";
import { Original, Pick, Tabs } from "./parts";
import { PickFile } from "./PickFile";
import { read, replaced, sameFile, stepless } from "./pipeline";
import type { Stage } from "./pipeline";
import { fieldList, fieldsIn, recordKinds, schemaFile, useSchemas } from "./schemas";
import type { Shared } from "./schemas";
import { source, stepName } from "./start";
import { Steps } from "./Steps";
import type { Mark } from "./Steps";
import { useDraft } from "./useDraft";
import { useAnswer, useCompiled, useRuns } from "./useRuns";
import type { Inputs } from "./useRuns";
import { useHeld, useTable } from "./views";
import { typeOf, answered, chosen, again, count, does, fails, hasProblem, list, outcome, place, rejection, repeated, show as shownAs, sure, tell, whole } from "./words";
import { YamlPane, units } from "./YamlPane";
import type { Problem } from "./YamlPane";
import { at } from "./yaml";

type View = "steps" | "graph" | "holo" | "yaml" | "rejected" | "changes";
/** What the open step shows. */
type Part = "records" | "groups" | "fields" | "form";

const FIND = [
  ["is", "is"],
  ["contains", "contains"],
  ["above", "is more than"],
  ["below", "is less than"],
  ["empty", "is empty"],
] as const;

const encoder = new TextEncoder();

/** The engine reports byte positions. Turn one into a position in the text. */
function character(text: string, byte: number) {
  if (encoder.encode(text).length === text.length) return byte;
  let bytes = 0;
  let index = 0;
  for (const c of text) {
    if (bytes >= byte) break;
    bytes += encoder.encode(c).length;
    index += c.length;
  }
  return index;
}

function unfit(stage: string, why: Unfit) {
  if (why === "several") return `${stage} reads one file. Choose one to test it with.`;
  if (why === "age") return `${stage} goes by the age of its files, which is not known for data kept on the server. Choose a file to test it with.`;
  if (why === "created") return `${stage} puts its files in order by when they were made, which a browser does not tell. Test it with one file.`;
  if (why === "none") return `${stage} would not read any of these files. Their names, sizes or dates do not fit its settings.`;
  if (why === "outside") return `${stage} would find no files. Its regular expression names a folder on a drive, but Clinker holds one only against files in the pipeline’s folder and the folders in it. For files on a drive, use a wildcard such as Z:/orders/*.csv.`;
  if (why === "folder") return `No folder could be worked out in which ${stage} reads any of these files. Check its pattern, and the names, sizes and dates of the files. If they are right, a real run can still find them.`;
  if ("alike" in why) return `${stage} reads files named ${why.alike} from more than one folder. A test cannot tell those apart.`;
  return `${stage} also reads ${list(why.missing)}. Choose all of its files to test it with.`;
}

function whyRefused(why: Refused["refused"]): [string, string?] {
  if (why === "limit") return ["This test needed more time or memory than a test run may use. Test with a smaller file. If the pipeline sets a low memory limit, raise it."];
  if (why === "engine") return ["Clinker met a fault of its own in this test, so there are no records to show. A real run may meet it too, or may finish."];
  if (why === "unwritable") return ["A step gives a value that a test run cannot show, such as the result of a division by zero inside a list, or a field a next to a field a.b that the schema of its source does not list. A real run may finish."];
  if (why === "varies") return [`This pipeline or some of its records failed in one run of this test and not in another, so there are no records to show. Something in it goes by the order of the records, which is not fixed, or by a value that is new in every run, such as the time.`];
  if (why === "too_large") return ["The test files are too large together. Use less than 32 MB."];
  if ("together" in why) {
    const { first, rejected, failure, varies } = why.together;
    const value = first.value ? ` (${first.value})` : "";
    return [
      (failure ? `${fails(varies)}. ${fault(failure).says} ` : "") + "Step counts cannot be shown for this data. In this pipeline one failed record also rejects the others in its group or file.",
      `The first failure is record ${count(first.row)}${first.origin && first.origin !== first.stage ? ` of ${first.origin}` : ""} at ${place(first.stage, first.inside)}: ${rejection(first.reason, first.field, !!first.value)}${value}. ${count(rejected)} ${rejected === 1 ? "record" : "records"} ${varies ? `${rejected === 1 ? "was" : "were"} rejected in this test. ${again(varies)}` : "would be rejected."}`,
    ];
  }
  if ("external" in why) {
    const { stage, needs } = why.external;
    const who = stage ?? "This pipeline";
    return [
      needs === "shared_steps"
        ? `${who} runs shared steps in a way that a test cannot, so records are not shown.`
        : needs === "other_data"
          ? `${who} reads from somewhere other than files. Test runs cannot do that yet, so records are not shown.`
          : needs === "path"
            ? `${who} uses a path that a test cannot. Write it from the pipeline's folder or from the top of the disk, without .. in it.`
            : needs === "schema"
              ? `${who} describes its fields in a form that a test cannot use.`
              : needs === "rules"
                ? `${who} takes rules from another file. Test runs cannot include those yet, so records are not shown.`
                : "This pipeline takes values from the machine it runs on, written as ${NAME}. A test does not have those, so records are not shown.",
    ];
  }
  if ("shared" in why) {
    const { shared } = why;
    if ("missing" in shared) return [`The shared steps in ${shared.missing} could not be opened, so records are not shown.`];
    if ("unreadable" in shared) return [`${shared.unreadable.path} does not hold shared steps that can be read, so records are not shown.`, shared.unreadable.detail];
    return [`${shared.unfit ?? "This pipeline"} uses something that a test of shared steps cannot, such as an input file of its own, so records are not shown.`];
  }
  if ("source_count" in why)
    return [`${why.source_count} uses $source.count. A test cannot tell what a real run gives for it, so records are not shown.`];
  if ("channel" in why) return ["This pipeline cannot run for this channel, so records are not shown.", why.channel];
  if ("schema" in why) {
    const { stage, path, detail } = why.schema;
    return [`${stage} takes its fields from ${path}, which ${detail ? "is not a list of fields" : "could not be opened"}.`, detail ?? undefined];
  }
  if ("names" in why)
    return [`${why.names} has another name in its config. Give it the same name in both places. Otherwise a real run can write an empty file or mix up records, so records are not shown.`];
  if ("files" in why) return [unfit(why.files.stage, why.files.why)];
  if ("missing_input" in why) return [`Choose a file to test ${why.missing_input} with.`];
  return ["This version of the pipeline has a problem, so it could not be tested.", why.invalid];
}

/** Whether a stage still has what a condition asks about. */
const fits = (clause: Clause, stage: Counted, groups?: Correlation | null) =>
  "outcome" in clause ? stage.outcomes.some((o) => o.key === clause.outcome) : "group" in clause ? keyOf(groups, clause.stage)?.fields.length === clause.group.length : "field" in clause && stage.fields.some((f) => f.name === clause.field.name);

export type SaveState = { label: string; busy?: boolean; act: (text: string, inputs: Inputs, along?: Along[]) => void; note?: ReactNode };

export function Workbench({
  host,
  opened,
  file,
  account,
  save,
  git,
  notice,
  onDirty,
  inputs = {},
  fresh = false,
  step = "",
  shared,
}: {
  host: Host;
  opened: Opened;
  /** The file name, or a way to choose another file. */
  file: ReactNode;
  account?: ReactNode;
  save: SaveState;
  /** Commit and push, when the pipeline is in a linked repository. */
  git?: (dirty: boolean) => ReactNode;
  /** Something went wrong outside the pipeline itself. */
  notice?: ReactNode;
  onDirty: (dirty: boolean) => void;
  /** Files to test with from the start. */
  inputs?: Inputs;
  /** The pipeline is in no file yet. */
  fresh?: boolean;
  /** The step to show first. */
  step?: string;
  /** Lists of fields that pipelines share. */
  shared?: Shared;
}) {
  const saved = opened.document.text;
  const draft = useDraft(saved);
  const text = draft.now;
  const dirty = text !== saved;
  const editable = opened.role === "editor";

  // While YAML is half typed, keep showing the last version that made sense.
  const parsed = useMemo(() => read(text), [text]);
  const good = useRef(parsed ? { text, pipeline: parsed } : undefined);
  if (parsed) good.current = { text, pipeline: parsed };
  const pipeline = good.current?.pipeline;
  const base = useMemo(() => read(saved), [saved]);

  const [mine, setMine] = useState<Inputs>(inputs);
  const [earlier, setEarlier] = useState<Earlier>();
  const versions = useMemo(() => [saved, text, ...(earlier ? [earlier.text] : [])], [saved, text, earlier]);
  const schemas = useSchemas(host, opened, versions);
  const channel = useChannel(host, opened);
  const across = useChannelCheck(host, opened);
  // The button that leaves a channel goes with it, and must not take the
  // place of someone on the keyboard along.
  const toChannels = useRef<HTMLButtonElement>(null);
  const withChannel = useRef(false);
  useEffect(() => {
    if (withChannel.current && !channel.chosen && document.activeElement === document.body) toChannels.current?.focus();
    withChannel.current = !!channel.chosen;
  }, [channel.chosen]);
  const unsaved = dirty || fresh;
  const changing = !!channel.draft;
  useEffect(() => onDirty(unsaved || changing), [unsaved, changing, onDirty]);
  const [finding, setFinding] = useState(false);
  const runs = useRuns(host, channel.run, text, mine, schemas, earlier?.text);
  const compiled = useCompiled(host, channel.run, text, schemas, channel.again);
  const { run, shown, stale } = runs;

  const [selected, setSelected] = useState(step);
  const [jump, setJump] = useState(0);
  const [view, setView] = useState<View>("steps");
  const [part, setPart] = useState<Part>("records");
  const table = useTable(opened, fresh);
  const [filters, setFilters] = useState<Filter[]>(table.view?.filters ?? []);
  const [find, setFind] = useState({ field: "", op: "is", value: "" });
  const [said, setSaid] = useState("");
  const [pin, setPin] = useState<Pin>();
  /** The call of shared steps that is looked into, and a step in there. */
  const [within, setWithin] = useState<{ calls: string[]; step?: string }>({ calls: [] });

  // Row numbers can change with an edit. Conditions on values still apply.
  const trial = shown?.result.trial;
  const seenTrial = useRef(trial);
  const correlation = shown?.result.correlation;
  const seenKeys = useRef(correlation);
  let active = filters;
  if (seenTrial.current !== trial) {
    seenTrial.current = trial;
    active = filters.filter((f) => {
      const stage = shown?.result.stages.find((s) => s.name === f.clause.stage);
      // Its reasons are numbered anew in every run.
      if (!stage || "record" in f.clause || "lost" in f.clause) return false;
      const { clause } = f;
      // The same value of another field is another group.
      if ("group" in clause && keyOf(seenKeys.current, clause.stage)?.fields.join("\0") !== keyOf(correlation, clause.stage)?.fields.join("\0")) return false;
      if ("journey" in clause) return !!shown?.result.journeys?.list.some((j) => j.key === clause.journey);
      return fits(clause, stage, correlation);
    });
    seenKeys.current = correlation;
  }
  useEffect(() => {
    if (active !== filters) setFilters(active);
  });
  const [held, setHeld] = useHeld(trial, shown?.inputs, true);
  const only = useMemo(() => active.map((f) => f.clause), [active]);
  const [narrowed, setNarrowed] = useState<{ key: string; result: Trial }>();
  const narrowKey = trial && only.length ? JSON.stringify([trial, only]) : "";
  const { start } = runs;
  useEffect(() => {
    if (!narrowKey || !trial) return;
    const stop = new AbortController();
    host
      .ask<Trial>(opened.document.id, trial, "stages", only, stop.signal)
      .then((r) => setNarrowed({ key: narrowKey, result: r }))
      .catch((error) => {
        if (stop.signal.aborted) return;
        // Only a run the server has let go is worth repeating.
        if (error instanceof Failed && error.status === 404) return start();
        setFilters(active.slice(0, -1));
        setSaid(`That could not be shown. ${explain(error)}`);
      });
    return () => stop.abort();
  }, [narrowKey]);
  // An answer to other conditions, or about another run, says nothing here.
  const fitting = narrowKey && narrowed?.key === narrowKey ? narrowed.result : undefined;
  const filtered = !!fitting;
  const failure = shown?.result.failure;
  const result = fitting ?? shown?.result;
  const stages = result?.stages;
  const counted = useMemo(() => new Map(stages?.map((s) => [s.name, s]) ?? []), [stages]);
  // A failed run stops part way, so its numbers say little beside the text.
  const finished = useMemo(
    () => (shown?.result.failure ? new Map<string, never>() : counted),
    [counted, shown?.result.failure],
  );

  /** The steps with a result. A failed run has none for those it did not finish. */
  const reached = useMemo(() => (failure ? new Map([...counted].filter(([, c]) => answered(c))) : counted), [counted, failure]);

  const stage =
    pipeline?.stages.find((s) => s.name === selected) ??
    pipeline?.stages.find((s) => counted.get(s.name)?.state === "failed") ??
    pipeline?.stages.find((s) => hasProblem(counted.get(s.name))) ??
    pipeline?.stages[0];
  const here = stage && counted.get(stage.name);

  // A draft that does not compile keeps the lines and fields of the last one
  // that did.
  const current = compiled?.result.outcome.view;
  const known = useRef(current && { text: compiled!.text, view: current });
  if (current && known.current?.view !== current) known.current = { text: compiled!.text, view: current };
  const last = known.current;
  const lines = last?.view;
  const fieldsOf = useMemo(() => {
    const plain = (fields: { name: string; ty?: string }[] = []) => fields.filter((f) => !f.name.startsWith("$")).map((f) => ({ name: f.name, type: f.ty }));
    const listed = (stage: Stage) => {
      const schema = at(stage.config, "schema");
      if (schema?.kind === "seq" || recordKinds(schema)) return fieldList(schema);
      const file = schemaFile(stage);
      return file && schemas?.[file] ? fieldsIn(schemas[file]) : undefined;
    };
    const viewed = last && { text: last.text, fields: new Map(last.view.stages.flatMap((s) => (s.fields?.length ? [[s.id, plain(s.fields)] as const] : []))) };
    const ran = shown && { text: shown.text, fields: new Map(shown.result.stages.map((s) => [s.name, plain(s.fields)])) };
    const { text: now, pipeline: read } = good.current ?? { text: "" };
    const [first, second] = [fieldsSince(viewed, now, read, listed), ran && fieldsSince(ran, now, read, listed)];
    return (name: string) => (first.get(name)?.length ? first.get(name) : second?.get(name)) ?? [];
  }, [last, pipeline, shown, schemas]);
  const arriving = useCallback(
    (name: string) => pipeline?.stages.find((s) => s.name === name)?.inputs.flatMap((i) => fieldsOf(i.stage).map((f) => f.name)) ?? [],
    [pipeline, fieldsOf],
  );

  const problems = useMemo((): (Problem & { stage?: Stage })[] => {
    if (compiled?.text !== text || compiled.channel !== channel.run.channel) return [];
    const errors = compiled.result.diagnostics.filter((d) => d.severity === "error").map((d) => ({ d, told: fault(d.message, arriving) }));
    const placed = (d: (typeof errors)[number]["d"]) => {
      if (!d.range) return;
      const from = character(text, d.range.start);
      return pipeline?.stages.find((s) => from >= s.from && from <= s.to);
    };
    const inside = errors.flatMap(({ d }) => {
      const at = placed(d);
      return at?.kind === "composition" ? [at.name] : [];
    });
    const lost = pipeline ? untold(pipeline, errors.map((e) => e.told), inside) : new Map<string, string>();
    return errors
      .map(({ d, told }) => {
        let from = d.range ? character(text, d.range.start) : 0;
        let to = d.range ? character(text, d.range.end) : 0;
        const stage = placed(d);
        const own = pipeline?.stages.find((s) => s.name === told.step);
        const cause = own && waits(told, own, lost);
        const says = cause ? `${told.step} cannot be checked until ${cause} is put right.` : told.says;
        // The engine marks where the step begins. The name it means says more.
        const name = !cause && stage && told.names ? namedAt(text, stage, told) : undefined;
        if (name !== undefined) [from, to] = [name, name + told.names![0].length];
        return {
          from: units(text, from),
          to: units(text, to),
          says,
          message: d.message,
          stage,
        };
      });
  }, [compiled, text, pipeline, channel.run.channel, arriving]);

  // Its files can add and leave out steps, which only a test of it tells.
  const forIt = channel.chosen && !stale ? shown : undefined;
  const [left, extra] = useMemo(() => {
    if (!forIt || !pipeline) return [[], []];
    const [here, run] = [pipeline.stages.map((s) => s.name), forIt.result.stages.map((s) => s.name)];
    return [here.filter((n) => !run.includes(n)), run.filter((n) => !here.includes(n))];
  }, [forIt, pipeline]);
  const provenance = compiled?.channel === channel.run.channel ? compiled?.result.outcome.view?.channel_provenance : undefined;

  const ends = useMemo(() => (failure && pipeline ? endings(pipeline.stages, counted) : undefined), [failure, pipeline, counted]);
  const marks = useMemo(() => {
    const all = new Map<string, Mark>();
    if (!pipeline) return all;
    const now = good.current!.text;
    for (const s of pipeline.stages) {
      const old = base?.stages.find((b) => b.name === s.name);
      const changed = fresh ? undefined : !old ? "new" : saved.slice(old.from, old.to) !== now.slice(s.from, s.to) ? "changed" : undefined;
      const found = problems.find((p) => p.stage?.name === s.name);
      const problem = found?.says;
      const raw = found && found.message !== problem ? found.message : undefined;
      const idle = left.includes(s.name) ? `Does not run for ${channel.chosen!.id}` : undefined;
      const ended = ends?.get(s.name)?.ended;
      if (changed || problem || idle || ended) all.set(s.name, { changed, problem, raw, idle, ended });
    }
    return all;
  }, [pipeline, base, saved, problems, fresh, left, ends]);

  const edited = useMemo(() => {
    const from = earlier ? read(earlier.text)?.stages : base?.stages;
    const [then, now] = [earlier?.text ?? saved, good.current?.text ?? ""];
    return new Set(pipeline?.stages.filter((s) => {
      const old = from?.find((o) => o.name === s.name);
      return old && then.slice(old.from, old.to) !== now.slice(s.from, s.to);
    }).map((s) => s.name));
  }, [pipeline, base, saved, earlier]);

  const journeys = result?.journeys ?? undefined;
  const copies = useMemo(() => repeated(stages ?? [], !!failure), [stages, failure]);
  const certain = useMemo(() => sure(stages ?? [], !!failure, copies, active.length > 1), [stages, failure, copies, active.length]);
  const told = useMemo(() => (journeys && stages ? tell(journeys.list, stages) : []), [journeys, stages]);
  const picked = active.length === 1 && "journey" in active[0].clause ? active[0].clause.journey : undefined;
  const pickedOutcome = active.length === 1 && "outcome" in active[0].clause ? active[0].clause : undefined;
  const follows = active.some((f) => "record" in f.clause);
  const followed = useAnswer<Followed[]>(host, opened, follows ? trial : undefined, "follow", only, start);
  const trail = useMemo(() => (follows && followed.current && followed.value ? new Map(followed.value.map((f) => [f.stage, f])) : undefined), [follows, followed.current, followed.value]);
  const groups = trial && correlation && !failure ? { host, opened, trial, all: correlation, gone: start } : undefined;
  const theGroup = groupOf(correlation, active);
  /** One group among thousands is shown as if there were no other records, which would hide it. */
  const lone = !!theGroup && filtered && correlation!.sources.reduce((n, s) => n + s.records, 0) > FEW;
  const drawn = useMemo(() => {
    if (!lone || !stages) return { counted, journeys };
    const own = alone(stages, journeys);
    return { counted: new Map(own.stages.map((s) => [s.name, s])), journeys: own.journeys };
  }, [lone, stages, counted, journeys]);
  const groupsHere = groups && stage && here && !stale && [...origins(counted, stage.name)].some((s) => keyOf(correlation, s)) ? groups : undefined;
  // How many failed is known only where every source tells it.
  const failedAll = correlation && result?.stages.every((s) => s.kind !== "source" || s.supply || keyOf(correlation, s.name)) ? correlation.sources.reduce((n, s) => n + s.failed, 0) : undefined;
  // The saved version on the same data, to say how many records each step had.
  const saw = dirty && !stale && !filtered && !failure && !runs.base?.failure ? runs.base : undefined;
  const before = useMemo(() => saw && new Map(saw.stages.map((s) => [s.name, s.out])), [saw]);
  const some = filtered && stages ? chosen(stages, active.map((f) => f.clause.stage), copies, !!failure)?.shown : undefined;
  const headline = (() => {
    // The numbers of another version are no result of this one.
    if (stale || !result?.ends || !stages) return;
    if (!filtered) return whole(result.ends, stages, failedAll);
    if (some === 0) return "No records fit";
    const those = some ? `The ${some === 1 ? "record" : `${count(some)} records`} you chose` : "Only the records you chose";
    if (!journeys) return those;
    // Records of a journey that is not listed can fit too, unless one was chosen.
    if (picked === undefined && journeys.all > journeys.list.length) return those;
    const fit = journeys.list.map((j, i) => ({ told: told[i], n: j.shown })).filter((j) => j.n !== 0);
    if (fit.length === 1 && fit[0].n !== null) return fit[0].told.says(fit[0].n);
    return those;
  })();

  const path = useMemo(() => (pin ? trace(lines, pin, pipeline) : undefined), [lines, pin, pipeline]);
  const follow = (next: Pin) => {
    setPin(pin?.stage === next.stage && pin.field === next.field ? undefined : next);
    setSelected(next.stage);
  };

  const select = (name: string) => {
    setSelected(name);
    setJump((n) => n + 1);
  };
  const [done, setDone] = useState<{ text: string; says: string }>();
  // Where the keyboard goes once the page shows what a button led to.
  const landing = useRef<"step" | "form">(undefined);
  useEffect(() => {
    const to = landing.current;
    landing.current = undefined;
    if (to === "step") (document.querySelector<HTMLElement>(".steps li[data-on] .stage-name") ?? document.querySelector<HTMLElement>(".details .tabs [aria-pressed=true]"))?.focus();
    if (to === "form") document.querySelector<HTMLElement>(".details .form :is(input, select, textarea, button)")?.focus();
  }, [jump]);
  const latest = useRef(text);
  latest.current = text;
  const edit = (next: Edit, then?: string, done?: string) => {
    // Never put a change in place that the file could not be read back from.
    if (next === undefined || !read(next)) return void setSaid("That could not be changed here. Edit it in the YAML.");
    // A form that closes can hand on its last words after something else was
    // changed, and must not undo that.
    if (latest.current !== text) return;
    setSaid("");
    draft.put(next);
    setDone(done ? { text: next, says: done } : undefined);
    // Without a choice, the step with a problem is shown. Solving that must not
    // take away the form that is being filled in.
    if (then) {
      landing.current = "step";
      select(then);
    } else if (stage) setSelected((now) => (pipeline?.stages.some((s) => s.name === now) ? now : stage.name));
    return true;
  };
  /** Narrow the records shown further, or no longer by this. */
  const toggle = (f: Filter) => {
    if (active.length >= 16 && !active.some((a) => a.id === f.id)) return setSaid("Remove a condition first. Up to 16 can be used together.");
    setFilters(active.some((a) => a.id === f.id) ? active.filter((a) => a.id !== f.id) : [...active, f]);
    if (f.clause.stage !== stage?.name) select(f.clause.stage);
    setPart("records");
    if (view === "rejected" || view === "changes") setView("steps");
  };
  /** Those of a saved view, without what the pipeline has no place for any more. */
  const conditions = (wanted: Filter[]) => {
    const stand = wanted.filter((f) => shown?.result.stages.some((s) => s.name === f.clause.stage && fits(f.clause, s, correlation)));
    const lost = wanted.filter((f) => !stand.includes(f));
    setSaid(lost.length ? `This view also asks for ${list(lost.map((f) => f.label))}, which this pipeline does not have any more.` : "");
    setFilters(stand);
  };
  /** Show these records instead of any chosen before. */
  const choose = (f: Filter) => {
    setSaid("");
    setFilters([f]);
    if (f.clause.stage !== stage?.name) select(f.clause.stage);
    setPart("records");
    if (view === "rejected" || view === "changes") setView("steps");
  };
  /** Show a correlation group or a reason for losing some, or let it go. */
  const pickGroup = (f: Filter, step?: string) => {
    setSaid("");
    if (view === "rejected" || view === "changes") setView("steps");
    if (active.length === 1 && active[0].id === f.id) return setFilters([]);
    setFilters([f]);
    if (step && pipeline?.stages.some((s) => s.name === step)) select(step);
  };
  /** Choose one of the numbers of a step, or let it go. */
  const pickOutcome = (s: Stage, key: string) => {
    const c = counted.get(s.name)!;
    const o = c.outcomes.find((x) => x.key === key)!;
    const id = `${s.name} ${key}`;
    // Records that are only looked up say nothing about the others,
    // and those of the only source are all there are. Both open their step
    // with all records.
    const read = [...counted.values()].filter((x) => x.kind === "source" && !x.supply).flatMap((x) => x.outcomes);
    const all = s.kind === "source" && !c.supply && o.total === read.reduce((n, x) => n + x.total, 0);
    if (active.length === 1 && active[0].id === id) setFilters([]);
    else if (all || (c.supply && c.outcomes.length === 1)) {
      setFilters([]);
      setSelected(s.name);
      setPart("records");
    } else {
      choose({ id, label: `${s.name}: ${outcome(o, s.kind)}`, clause: { stage: s.name, outcome: key } });
    }
  };
  const journey = (at?: number) => {
    setSaid("");
    if (at === undefined || !journeys) return setFilters([]);
    const { key, start } = journeys.list[at];
    setFilters([{ id: `journey ${key}`, label: `${told[at].what}, ${told[at].where}`, clause: { stage: start, journey: key } }]);
    setSelected(told[at].at);
    setPart("records");
  };
  /** Open a step from a list of them. */
  const show = (name: string, next: Part = "records") => {
    select(name);
    setPart(next);
    if (view === "rejected" || view === "changes") setView("steps");
  };
  const undo = draft.undo;
  const redo = draft.redo;
  const review = () => {
    setView("changes");
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !(e.target instanceof HTMLElement && e.target.closest("input, select, textarea, dialog, .cm-editor"))) setPin(undefined);
      if (!(e.metaKey || e.ctrlKey)) return;
      const typing = e.target instanceof HTMLElement && !!e.target.closest("input, textarea, .cm-editor");
      const key = e.key.toLowerCase();
      if (save.busy) {
        // What is being saved must stay what is shown.
        if (key === "s" || key === "z") e.preventDefault();
      } else if (key === "s") {
        e.preventDefault();
        if (unsaved) review();
      } else if (!typing && key === "z") {
        e.preventDefault();
        if (e.shiftKey) redo();
        else undo();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [unsaved, undo, redo, save.busy]);

  useEffect(() => {
    if (!unsaved) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [unsaved]);

  const assigned = useMemo(() => {
    const names: { [stage: string]: string } = {};
    for (const u of shown?.result.inputs ?? []) if (u.kind === "assigned") names[u.stage] = u.name?.split("/").at(-1) ?? "";
    for (const [, path, node] of opened.debug_inputs ?? []) names[node] ??= path.split("/").at(-1)!;
    return names;
  }, [shown, opened]);
  const onData = (name: string, given?: { name: string; data: Data }) => {
    if (stage) setSelected((now) => now || stage.name);
    setMine((all) => {
      const { [name]: _, ...rest } = all;
      return given ? { ...rest, [name]: given } : rest;
    });
  };
  const against = channel.run;
  const attempt = useMemo<Try | undefined>(() => {
    if (!against.tests || !schemas || runs.slow) return;
    const data = Object.fromEntries(Object.entries(mine).map(([k, v]) => [k, v.data]));
    return (text, step, signal) => host.sample(against, text, data, schemas, step, signal);
  }, [host, against, schemas, mine, runs.slow]);
  const names = (use: boolean): Named => (step, from, name) => {
    const to = pipeline?.stages.find((s) => s.name === step);
    return !!to && namesField(good.current!.text, to, from, name, use);
  };
  const uses = (field: string, of?: string, next?: string[]) => usedLater(lines, of ?? stage?.name ?? "", field, next, names(false));
  /** What a word of the YAML is, if it is a field there. */
  const about = async (name: string, word: string, of?: string) => {
    const inputs = pipeline?.stages.find((s) => s.name === name)?.inputs ?? [];
    // A look-up names the input that a field comes from. Alone, it is its own.
    const from = pipeline?.stages.find((s) => s.name === name)?.kind === "combine" ? inputs.filter((i) => (i.role ?? i.stage) === of) : undefined;
    if (of && !from?.length) return;
    const known = [...(from ?? inputs).map((i) => i.stage), ...(of ? [] : [name])].flatMap((s) => fieldsOf(s)).find((f) => f.name === word);
    if (!known) return;
    const told = [known.type && (kindOf(known.type) ?? known.type), known.type?.endsWith("?") && "can be empty"].filter(Boolean).join(", ");
    const first =
      trial && !stale && counted.get(name)?.received
        ? await host.ask<Record_>(opened.document.id, trial, { record: { stage: name, id: 0 } }, []).catch(() => undefined)
        : undefined;
    // The record that is looked up is not told, only the one it is for.
    const arrived = from ? from.length === 1 && from[0].stage === first?.from && inputs.filter((i) => i.stage === first?.from).length === 1 : true;
    const [before, after] = [arrived ? (first?.before_fields?.indexOf(word) ?? -1) : -1, of ? -1 : (first?.fields.indexOf(word) ?? -1)];
    const value = before >= 0 ? first!.before!.cells[before] : after >= 0 ? first!.after.cells[after] : undefined;
    return `${word}${told && `: ${told}`}${value === undefined ? "" : `. First record here: ${shownAs(value)}`}`;
  };

  const sources = shown?.result.stages.filter((s) => s.kind === "source") ?? [];
  const tested = sources.length ? `Tested on every record: ${list(sources.map((s) => `${count(s.received)} from ${s.name}`))}.` : "";
  const guessed = shown?.result.inputs.filter((u) => u.guessed).map((u) => u.stage) ?? [];
  const other = shown?.result.inputs.filter((u) => u.by_start || u.tied).map((u) => u.stage) ?? [];
  const unlike = other.length > 0 && `A real run can read other files for ${list(other)}. The form of that step says why.`;
  const guess = guessed.length > 0 && `The folder of the files of ${list(guessed)} is a guess. A real run can read other ones of them or in another order, and rules that read their path can give another result.`;
  const which = `${fresh ? "Your new pipeline" : dirty ? "Your unsaved draft" : "The saved version"}${channel.chosen ? `${channel.draft ? " with unsaved changes" : ""} for ${channel.chosen.id}` : ""}.`;
  const refused = run.state === "refused" ? whyRefused(run.why) : undefined;
  const missing = run.state === "refused" && typeof run.why === "object" && "missing_input" in run.why ? run.why.missing_input : undefined;
  // The errors of a run can be listed even when its stages cannot be counted.
  const withheld = run.state === "refused" && !!run.trial;
  const listed = run.state === "refused" ? run.trial : shown?.result.trial;
  const varies = shown?.result.varies ?? null;
  const lineCount = dirty ? new Set(diffLines(saved, text)).size : 0;
  // Half typed, or valid in a form that is not read here. Only the engine can tell.
  const broken = !parsed;
  const older = shown && stale && pipeline && !broken;
  const asks = pipeline?.stages.some((s) => s.name === missing);
  const elsewhere = "The steps are from an earlier version of the YAML. Make this change in the YAML instead.";
  const troubled = pipeline?.stages.filter((s) => hasProblem(counted.get(s.name))) ?? [];
  const fields = here?.fields.map((f) => f.name) ?? [];
  const field = fields.includes(find.field) ? find.field : (fields[0] ?? "");

  const listing = view !== "changes" && view !== "rejected";
  const wrong = stage && marks.get(stage.name);
  // Shared steps that are open are left once the draft has them no more.
  const opening = within.calls.length > 0 && listing && view !== "yaml" ? findCall(pipeline, schemas, within.calls) : undefined;
  const ran = opening && findCall(read(shown?.text ?? ""), shown?.schemas, within.calls);
  const enter = (calls: string[], step?: string) => {
    if (!calls.length && within.calls.length) {
      landing.current = "step";
      select(within.calls[0]);
    }
    setWithin({ calls, step });
  };
  const details = stage && pipeline && (
    <section className="details" aria-label="Details">
      <Tabs
        label="What to show of this step"
        value={part === "groups" && !groupsHere ? "records" : part}
        onChange={(next) => {
          setSelected(stage.name);
          setPart(next);
        }}
        options={[
          ["records", "Records"],
          ...(groupsHere ? [["groups", "Correlation groups"] as const] : []),
          ["fields", "Fields"],
          ["form", "Form"],
        ]}
      />
      {done?.text === text && (
        <p role="status" className="row said-done">
          {done.says}{" "}
          <button
            onClick={(e) => {
              // The button goes with what it undoes.
              e.currentTarget.closest("section")?.querySelector("button")?.focus();
              undo();
            }}
          >
            Undo
          </button>
        </p>
      )}
      {part === "records" && here && shown && stale && run.state !== "running" && <p className="hint">These records are from before your latest change.</p>}
      {stage.kind === "composition" && findCall(pipeline, schemas, [stage.name]) && (
        <div className="row">
          <LookInside name={stage.name} onOpen={() => enter([stage.name])} />
        </div>
      )}
      {part === "form" && view !== "steps" && (
        <h2>
          {stage.name} <span className="step-type">{typeOf(stage)}</span>
        </h2>
      )}
      {view !== "steps" && wrong?.problem && (
        <div className="stage-problem">
          {wrong.problem}
          {wrong.raw && <Original says={wrong.problem} message={wrong.raw} />}
        </div>
      )}
      {part === "form" ? (
        editable ? (
          <StageForm
            key={stage.name}
            text={good.current!.text}
            pipeline={pipeline}
            stage={stage}
            counted={failure ? undefined : shown?.result.stages.find((s) => s.name === stage.name)}
            stale={stale}
            fieldsOf={fieldsOf}
            assigned={assigned}
            mine={mine}
            used={stale ? undefined : shown?.result.inputs.find((u) => u.stage === stage.name)}
            run={broken ? undefined : attempt}
            // An answer about other text says nothing yet.
            fine={compiled?.text === text && compiled.channel === channel.run.channel ? !problems.length : undefined}
            uses={uses}
            onEdit={(next, then, done) => (broken ? setSaid(elsewhere) : edit(next, then, done))}
            onData={onData}
            schemas={schemas}
            folder={opened.workspace_folder}
            shared={shared}
            groups={shown && trial ? { host, opened, trial, all: correlation ?? { sources: [], causes: [] }, gone: start } : undefined}
            onYaml={() => {
              setView("yaml");
              setJump((n) => n + 1);
            }}
          />
        ) : (
          <p className="form hint">You can look at this pipeline but not change it. {does(stage, pipeline)}.</p>
        )
      ) : part === "fields" ? (
        <FieldsLens stage={stage} counted={here} stale={stale} view={lines} fieldsOf={fieldsOf} onSelect={select} pipeline={pipeline} pin={pin} path={path} channel={channel.chosen?.id} onPin={follow} named={names(true)} />
      ) : part === "groups" && groupsHere ? (
        <GroupsAt key={`${trial} ${stage.name}`} asked={groupsHere} stage={stage.name} meet={meeting(correlation, stages ?? [], stage.name)} filters={active} onPick={(f) => pickGroup(f)} />
      ) : here && shown ? (
        <Records
          key={stage.name}
          host={host}
          opened={opened}
          trial={shown.result}
          stage={stage}
          fields={fieldsOf(stage.name)}
          counted={here}
          certain={certain}
          stale={stale}
          filters={active}
          onFilter={toggle}
          gone={runs.start}
          channel={channel.chosen?.id}
          onErrors={() => setView("rejected")}
          table={table}
          held={held}
          onHold={setHeld}
          onGroup={(f) => pickGroup(f)}
          onConditions={conditions}
          onFix={() => {
            landing.current = "form";
            setSelected(stage.name);
            setPart("form");
            setJump((n) => n + 1);
          }}
        />
      ) : (
        <p className="hint">{run.state === "off" ? "Records are not shown for this pipeline." : run.state === "running" ? "Testing…" : shown ? "This step is new. Its records appear after the next test." : "Records appear here after a test run."}</p>
      )}
    </section>
  );

  return (
    <div className="workbench">
      <header>
        {file}
        <span className={unsaved ? "status draft" : "status"}>{fresh ? "Not saved yet" : dirty ? "Unsaved draft" : "Saved"}</span>
        <span className="grow" />
        {opened.channels && !fresh && !channel.chosen && <button ref={toChannels} onClick={() => setFinding(true)}>Choose a channel</button>}
        {draft.past.length > 0 && <button onClick={undo}>Undo</button>}
        {draft.future.length > 0 && <button onClick={redo}>Redo</button>}
        <button className={unsaved ? "primary" : ""} onClick={review}>
          {fresh ? "Save this pipeline" : dirty ? `Review ${count(lineCount)} ${lineCount === 1 ? "line" : "lines"} and save` : "No changes"}
        </button>
        {account}
      </header>

      {finding && (
        <ChooseChannel
          host={host}
          opened={opened}
          chosen={channel.chosen?.id}
          onChoose={(id) => {
            setFilters([]);
            channel.choose(id);
          }}
          onCheck={schemas && ((query) => across.start(text, schemas, query))}
          onClose={() => setFinding(false)}
        />
      )}
      {schemas && (
        <ChannelCheck
          check={across}
          text={text}
          schemas={schemas}
          onChoose={(id) => {
            setFilters([]);
            channel.choose(id);
          }}
        />
      )}
      {channel.chosen && (
        <ForChannel
          channel={channel.chosen}
          groups={provenance?.groups ?? []}
          byGroup={provenance?.overrides.filter((o) => o.layer === "group") ?? []}
          unknown={provenance?.unknown ?? []}
          added={extra}
          gone={left}
          problem={channel.chosen.problem ?? (run.state === "off" ? problems.find((p) => !p.stage)?.says : undefined)}
          editable={editable}
          settings={pipeline?.settings ?? []}
          edit={channel}
          onAnother={() => setFinding(true)}
          onLeave={() => {
            setFilters([]);
            channel.choose();
          }}
        />
      )}
      {channel.problem && (
        <p role="alert" className="said">
          {channel.problem}
        </p>
      )}
      <div className={`page at-${view}`}>
        <div className="head">
          <div className="summary">
            {headline && !refused && <h2 className="headline">{headline}</h2>}
            <div className="run" role="status">
              {broken && pipeline && (
                <span>
                  <strong>Klinx cannot show this version of the YAML as steps.</strong> The steps below are from the last version it could show
                  {shown && ", with the counts of the latest test"}.
                </span>
              )}
              {missing && !asks ? (
                <span>
                  <strong>This version cannot be tested here.</strong> It needs a file for {missing}, which is chosen on that step, and Klinx cannot show that step.{older && " The counts below are from an earlier version."}
                </span>
              ) : refused ? (
                <span>
                  <strong>{refused[0]}</strong>{" "}
                  {refused[1] && (!problems.some((p) => p.stage) || channel.chosen) && <span className="wrap">{fault(refused[1], arriving).says}</span>}
                  {older && " The counts below are from an earlier version."}
                  {refused[1] && (!problems.some((p) => p.stage) || channel.chosen) && <Original says={fault(refused[1], arriving).says} message={refused[1]} />}
                </span>
              ) : run.state === "off" ? (
                <span>
                  <strong>Records are not shown.</strong>{" "}
                  {editable ? "Test runs are not available for this pipeline here. You can still change, check and save it." : "Only people who can change this pipeline can test it."}
                </span>
              ) : run.state === "failed" ? (
                <span>
                  <strong>The test did not run.</strong> {run.why}{older && " The counts below are from an earlier version."}
                </span>
              ) : runs.waiting ? (
                <span>
                  <strong>Your draft changed after this test.</strong> {pipeline && "The counts below describe the earlier version."}
                </span>
              ) : run.state === "running" ? (
                <span>
                  <strong>{shown ? "Testing your change…" : "Testing…"}</strong> {shown && pipeline && "The counts below are from the version before it."}
                </span>
              ) : failure ? (
                <span>
                  <strong>{fails(varies)}.</strong> No output would be finished. {fault(failure).says} {again(varies)} {guess} {unlike}
                  <Original says={fault(failure).says} message={failure} />
                </span>
              ) : (
                <span>
                  <strong>{which}</strong> {tested} Nothing was written to the outputs. {again(varies)} {guess} {unlike}
                </span>
              )}
              {(run.state === "failed" || runs.waiting) && <button onClick={runs.start}>Test {runs.waiting ? "this draft" : "again"}</button>}
              {withheld && pipeline && (
                <button
                  onClick={() => {
                    setView("rejected");
                  }}
                >
                  See the rejected records
                </button>
              )}
              {missing && asks && (
                <button
                  onClick={() => {
                    show(missing, "form");
                  }}
                >
                  Choose a file
                </button>
              )}
            </div>
          </div>
          <Tabs
            label="Views"
            className="views"
            value={view}
            onChange={(v) => {
              setView(v);
              setJump((n) => n + 1);
            }}
            options={[
              ["steps", "Steps"],
              ["graph", "Graph"],
              ["holo", "3D"],
              ["rejected", "Rejected"],
              ["changes", "Changes"],
              ["yaml", "YAML"],
            ]}
          />
        </div>
        {notice && (
          <div role="alert" className="notice">
            {notice}
          </div>
        )}
        {said && (
          <p role="alert" className="said">
            {said}
          </p>
        )}
        {opening && view !== "yaml" && view !== "rejected" && view !== "changes" ? (
          <Inside
            key={JSON.stringify(within)}
            host={host}
            opened={opened}
            name={opened.document.id.path.split("/").at(-1)!}
            calls={within.calls}
            call={opening}
            trial={ran ? shown?.result : undefined}
            view={view}
            stale={stale}
            waiting={run.state === "off" ? "Records are not shown for this pipeline." : run.state === "running" ? "Testing…" : "Records appear here after a test run."}
            channel={channel.chosen?.id}
            step={within.step}
            onGo={enter}
            onErrors={() => setView("rejected")}
            onGraph={() => setView("graph")}
            table={table}
            gone={runs.start}
          />
        ) : (
          <>
            {journeys && told.length > 0 && !broken && (view === "steps" || view === "graph" || view === "holo") && (
              <JourneyBar journeys={some === 0 ? { ...journeys, list: journeys.list.map((j) => ({ ...j, shown: 0 })) } : journeys} records={result?.ends?.records ?? 0} told={told} filtered={filtered} copies={copies} picked={picked} onPick={journey} />
            )}
            {stages && !journeys && !failure && !broken && !withheld && (view === "steps" || view === "graph" || view === "holo") && <p className="hint more">The journeys of these records take too much room to list.</p>}
            {groups && !stale && !broken && (view === "steps" || view === "graph" || view === "holo") && (
              <Overview key={trial} asked={groups} filters={active} group={theGroup} onPick={pickGroup} onLost={() => setView("rejected")} />
            )}
            <div className="choosing">
              {listing && shown && (
                <Choice filters={active} stages={fitting?.stages} copies={copies} failed={!!failure} hint={!broken && (!failure || [...counted.values()].some((c) => c.outcomes.some((o) => o.total))) && !withheld && view !== "yaml"} onRemove={toggle} onClear={() => setFilters([])} />
              )}
              <div className="controls">
                {listing && here && shown && (
                  <form
                    className="find"
                    onSubmit={(e) => {
                      e.preventDefault();
                      const value = find.value.trim();
                      const op = find.op as "is";
                      if (!field || (!value && find.op !== "empty")) return;
                      if ((find.op === "above" || find.op === "below") && !/^-?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(value)) return setSaid("Enter a number to compare with.");
                      setSaid("");
                      const words = FIND.find(([k]) => k === find.op)![1];
                      const clause: Clause = { stage: stage!.name, field: { name: field, op, value } };
                      const id = `${stage!.name} ${field} ${find.op} ${value}`;
                      if (!active.some((a) => a.id === id)) toggle({ id, label: `${field} ${words}${find.op === "empty" ? "" : ` ${value}`}`, clause });
                    }}
                  >
                    <span>
                      Find at <strong className="code">{stage!.name}</strong> where
                    </span>
                    <Pick label="Field to search" value={field} options={fields} onChange={(f) => setFind({ ...find, field: f })} code />
                    <Pick label="Comparison" value={find.op} options={FIND} onChange={(op) => setFind({ ...find, op })} />
                    {find.op !== "empty" && <input aria-label="Value to find" value={find.value} onChange={(e) => setFind({ ...find, value: e.target.value })} />}
                    <button>Find</button>
                  </form>
                )}
                {listing && (
                  <div className="tools">
                    {pipeline && pipeline.stages.length > 8 && stage && (
                      <Pick label="Go to a step" value={stage.name} options={pipeline.stages.map((s) => s.name)} onChange={select} code />
                    )}
                    {troubled.length > 0 && view !== "yaml" && (
                      <button
                        className="link bad"
                        onClick={() => {
                          const now = troubled.findIndex((s) => s.name === stage?.name);
                          select(troubled[(now + 1) % troubled.length].name);
                          setPart("records");
                        }}
                      >
                        {troubled.length === 1 ? "1 step has a problem" : `${troubled.length} steps have problems`}
                      </button>
                    )}
                  </div>
                )}
              </div>
            </div>
            {pin && (
              <div className="following" role="status">
                <span className="wrap">
                  {path ? (
                    <>
                      Following <strong className="code">{pin.field}</strong> of <strong className="code">{pin.stage}</strong> through {count(path.fields.size)} {path.fields.size === 1 ? "step" : "steps"}
                      {path.unsure && ". Some links of this pipeline are not known, so the way can be longer"}
                    </>
                  ) : (
                    <>
                      <strong className="code">{pin.field}</strong> of <strong className="code">{pin.stage}</strong> {lines ? "is not in the pipeline any more" : "can be followed once the pipeline has no problems"}
                    </>
                  )}
                </span>
                <button onClick={() => setPin(undefined)}>Stop following</button>
              </div>
            )}
            {view === "changes" ? (
              <section className="details sheet-page" aria-label="Details">
                <Changes
                  before={earlier?.text ?? saved}
                  after={text}
                  since={earlier?.label}
                  effects={runs.effects}
                  running={!runs.untested}
                  onSelect={(s) => {
                    show(s);
                  }}
                  pick={opened.history && <Versions host={host} opened={opened} value={earlier} onChange={setEarlier} />}
                  git={git?.(dirty)}
                  fresh={fresh}
                  edited={edited}
                  onOpen={setView}
                  readAt={(stage) => readAt(lines, stage)}
                >
                  <div className="stack tight">
                    <div className="row">
                      {earlier && editable && text !== earlier.text && (
                        <button
                          onClick={() => {
                            draft.put(earlier.text);
                            setEarlier(undefined);
                          }}
                        >
                          Go back to this version
                        </button>
                      )}
                      {editable && unsaved && (
                        <button className="primary" disabled={save.busy} onClick={() => save.act(text, mine)}>
                          {save.label}
                        </button>
                      )}
                      {draft.past.length > 0 && <button onClick={undo}>Undo last change</button>}
                    </div>
                    {save.note}
                  </div>
                </Changes>
              </section>
            ) : view === "rejected" && pipeline ? (
              <section className="details sheet-page" aria-label="Details">
                <Rejected
                  host={host}
                  opened={opened}
                  pipeline={pipeline}
                  text={good.current!.text}
                  trial={listed}
                  totals={withheld ? undefined : shown?.result}
                  editable={editable}
                  groups={withheld ? undefined : groups}
                  chosen={active.length === 1 ? active[0] : undefined}
                  onGroup={pickGroup}
                  stale={stale && !withheld}
                  following={active.length > 0}
                  gone={runs.start}
                  onFilter={choose}
                  onStage={(s) => {
                    show(s, "form");
                  }}
                  onInside={(calls, step) => {
                    if (!findCall(pipeline, schemas, calls)) return setSaid("The shared steps are not in this version of the pipeline any more.");
                    setView("steps");
                    enter(calls, step);
                  }}
                  onEdit={(next) => (broken ? setSaid(elsewhere) : edit(next))}
                />
              </section>
            ) : view === "graph" && pipeline && stage ? (
              <div className="split across">
                <main aria-label="Steps">
                  <Graph
                    pipeline={pipeline}
                    counted={lone ? drawn.counted : reached}
                    correlation={correlation}
                    filtered={filtered}
                    stale={stale && !!shown}
                    failure={failure}
                    copies={copies}
                    certain={certain}
                    selected={stage.name}
                    picked={pickedOutcome}
                    marks={marks}
                    fieldsOf={fieldsOf}
                    pin={pin}
                    path={path}
                    onSelect={(s) => setSelected(s.name)}
                    onOutcome={pickOutcome}
                    onPin={follow}
                  />
                </main>
                {details}
              </div>
            ) : view === "holo" && pipeline && stage ? (
              <div className="split deep">
                <main aria-label="Steps">
                  <Suspense fallback={<p className="empty">Drawing the steps</p>}>
                    <Holo
                      pipeline={pipeline}
                      counted={lone ? drawn.counted : reached}
                      journeys={drawn.journeys}
                      before={saw}
                      filtered={filtered}
                      stale={stale && !!shown}
                      failure={failure}
                      copies={copies}
                      selected={stage.name}
                      picked={pickedOutcome}
                      marks={marks}
                      onSelect={(s) => setSelected(s.name)}
                      onOutcome={pickOutcome}
                      onGraph={() => setView("graph")}
                    />
                  </Suspense>
                </main>
                {details}
              </div>
            ) : view === "yaml" ? (
              <div className="split">
                <main aria-label="Steps">
                  <YamlPane
                    text={text}
                    onChange={(t) => draft.put(t, true)}
                    onSelect={setSelected}
                    onUndo={undo}
                    onRedo={redo}
                    readOnly={!editable}
                    jump={jump}
                    selected={stage?.name ?? ""}
                    pipeline={parsed}
                    counted={finished}
                    stale={stale}
                    failed={!!failure}
                    problems={problems}
                    about={about}
                    fieldsOf={fieldsOf}
                    before={fresh ? undefined : saved}
                  />
                </main>
                {details}
              </div>
            ) : pipeline && stage ? (
              <main aria-label="Steps">
                <Steps
                  pipeline={pipeline}
                  counted={drawn.counted}
                  journeys={drawn.journeys}
                  correlation={correlation}
                  group={filtered ? theGroup : undefined}
                  filtered={filtered}
                  stale={stale && !!shown}
                  testing={run.state === "running"}
                  failed={!!failure}
                  certain={certain}
                  selected={stage.name}
                  marks={marks}
                  path={path}
                  before={before}
                  single={follows}
                  trail={trail}
                  onSelect={(s) => {
                    setSelected(s.name);
                  }}
                  picked={pickedOutcome}
                  onOutcome={pickOutcome}
                >
                  {details}
                </Steps>
                {editable && (
                  <div className="row add-input">
                    <PickFile
                      label="Add an input file"
                      onPick={(file, layout, given) => {
                        if (broken) return setSaid(elsewhere);
                        if (replaced(pipeline).some((path) => sameFile(path, file)))
                          return setSaid(`This pipeline writes a file named ${file} itself, so a run would replace the one you add. Give one of them another name.`);
                        const name = freeName(pipeline, stepName(file));
                        if (!edit(insertSource(text, pipeline, name, source(name, file, layout)), name)) return;
                        onData(name, given);
                        setPart("form");
                      }}
                    />
                  </div>
                )}
              </main>
            ) : (
              <main aria-label="Steps">
                <p className="empty">
                  {stepless(text)
                    ? `This file does not list any steps yet.${editable ? " Open YAML to write them." : ""}`
                    : `Klinx cannot show this file as steps. Open YAML to ${editable ? "read and change" : "read"} it.`}
                </p>
              </main>
            )}
          </>
        )}
      </div>
    </div>
  );
}

/** Numbers of the lines that differ, counting a replaced line once. */
function diffLines(before: string, after: string): number[] {
  const a = before.split("\n");
  const b = after.split("\n");
  const left = new Map<string, number>();
  for (const l of a) left.set(l, (left.get(l) ?? 0) + 1);
  const added = b.flatMap((l, i) => {
    const n = left.get(l) ?? 0;
    if (n) left.set(l, n - 1);
    return n ? [] : [i + 1];
  });
  const gone = [...left.values()].reduce((n, v) => n + v, 0);
  return gone > added.length ? Array.from({ length: gone }, (_, i) => i) : added.length ? added : [0];
}
