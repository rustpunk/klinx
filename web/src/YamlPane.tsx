import { useEffect, useRef } from "react";
import { acceptCompletion, autocompletion } from "@codemirror/autocomplete";
import { defaultKeymap, indentWithTab } from "@codemirror/commands";
import { yaml } from "@codemirror/lang-yaml";
import { HighlightStyle, bracketMatching, indentOnInput, syntaxHighlighting } from "@codemirror/language";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import { Compartment, EditorState, RangeSetBuilder, StateEffect, StateField, Text, Transaction } from "@codemirror/state";
import { Decoration, EditorView, GutterMarker, MatchDecorator, ViewPlugin, WidgetType, drawSelection, gutter, highlightActiveLine, hoverTooltip, keymap, lineNumbers } from "@codemirror/view";
import type { DecorationSet, ViewUpdate } from "@codemirror/view";
import { tags } from "@lezer/highlight";
import type { Counted } from "./api";
import { edits } from "./diff";
import type { Pipeline } from "./pipeline";
import { offers } from "./suggest";
import type { Field } from "./suggest";
import { LOST, doubled, doubt, isProblem, repeated, tally } from "./words";

export type Problem = { from: number; to: number; /** As the engine says it. */ message: string; /** In plain words. */ says: string };
type Notes = { selected: string; pipeline?: Pipeline; counted: Map<string, Counted>; stale: boolean; failed: boolean; problems: Problem[] };

/** The same counts as in Steps, above each stage of the file. */
class CountsWidget extends WidgetType {
  constructor(private stage: Counted, private stale: boolean, private copies: boolean) {
    super();
  }
  private get key() {
    return `${this.stale}${this.copies}${this.stage.followed}${doubt(this.stage)}${this.stage.outcomes.map((o) => `${o.key}${o.shown}/${o.total}`).join()}`;
  }
  eq(other: CountsWidget) {
    return other.key === this.key;
  }
  toDOM() {
    const row = document.createElement("div");
    row.className = "cm-counts";
    if (this.stale) row.append("Before your change:");
    if (this.stage.followed === false) {
      row.append(LOST);
      return row;
    }
    for (const o of this.stage.outcomes) {
      const part = document.createElement("span");
      const { n: number, says, rest } = tally(o, this.stage, true, this.copies);
      if (isProblem(o) && o.shown) part.className = "bad";
      if (o.kind === "held") part.className = "held";
      const n = document.createElement("strong");
      n.textContent = number;
      part.append(n, ` ${says}${rest && `, ${rest}`}`);
      row.append(part);
    }
    const why = doubt(this.stage);
    if (why) row.append(why);
    return row;
  }
}

/** What is wrong, below the line it is about. */
class ProblemWidget extends WidgetType {
  constructor(private says: string, private raw: string) {
    super();
  }
  eq(other: ProblemWidget) {
    return other.says === this.says && other.raw === this.raw;
  }
  toDOM() {
    const row = document.createElement("div");
    row.className = "cm-says";
    row.textContent = this.says;
    if (this.raw !== this.says) row.title = `Message from Clinker: ${this.raw}`;
    return row;
  }
}

/** Convert a position in the file to one in the editor. */
export const units = (text: string, at: number) => at - (text.slice(0, at).match(/\r\n/g)?.length ?? 0);

// The editor keeps the file's own line endings when its text is read back.
const endings = new Compartment();
const ending = (text: string) => (text.includes("\r\n") ? "\r\n" : "\n");

const setNotes = StateEffect.define<Notes>();
const marks = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(value, tr) {
    let next = value.map(tr.changes);
    for (const e of tr.effects) if (e.is(setNotes)) next = decorate(tr.state, e.value);
    return next;
  },
  provide: (f) => EditorView.decorations.from(f),
});

function decorate(state: EditorState, { selected, pipeline, counted, stale, failed, problems }: Notes) {
  const found: { from: number; to: number; deco: Decoration }[] = [];
  const doc = state.doc;
  const copies = repeated([...counted.values()], failed);
  for (const s of pipeline?.stages ?? []) {
    // Lines, because the editor counts a Windows line ending as one unit.
    if (s.lastLine > doc.lines) continue;
    const c = counted.get(s.name);
    const first = doc.line(s.firstLine);
    if (c) found.push({ from: first.from, to: first.from, deco: Decoration.widget({ widget: new CountsWidget(c, stale, doubled(c, copies)), block: true, side: -1 }) });
    if (s.name === selected)
      for (let n = first.number; n <= s.lastLine; n++)
        found.push({ from: doc.line(n).from, to: doc.line(n).from, deco: Decoration.line({ class: "cm-selected-stage" }) });
  }
  for (const p of problems) {
    if (p.to > doc.length || p.to <= p.from) continue;
    found.push({ from: p.from, to: p.to, deco: Decoration.mark({ class: "cm-problem" }) });
    const end = doc.lineAt(p.from).to;
    found.push({ from: end, to: end, deco: Decoration.widget({ widget: new ProblemWidget(p.says, p.message), block: true, side: 1 }) });
  }
  found.sort((a, b) => a.from - b.from || a.deco.startSide - b.deco.startSide);
  const builder = new RangeSetBuilder<Decoration>();
  for (const f of found) builder.add(f.from, f.to, f.deco);
  return builder.finish();
}

/** Beside a line that differs from the saved file, or before which one is gone. */
class EditMarker extends GutterMarker {
  constructor(private kind: "came" | "gone", private says: string) {
    super();
  }
  eq(other: EditMarker) {
    return other.kind === this.kind && other.says === this.says;
  }
  toDOM() {
    const mark = document.createElement("div");
    mark.className = this.kind;
    mark.title = this.says;
    return mark;
  }
}
type Edits = ReturnType<typeof edits>;
const NONE: Edits = { came: new Map(), gone: new Map() };
const setEdits = StateEffect.define<Edits>();
const editsField = StateField.define<Edits>({
  create: () => NONE,
  update: (value, tr) => tr.effects.reduce((v, e) => (e.is(setEdits) ? e.value : v), value),
});
const markEdits = [
  editsField,
  gutter({
    class: "cm-edits",
    lineMarker: (view, block) => {
      const { came, gone } = view.state.field(editsField);
      const { number, to } = view.state.doc.lineAt(block.from);
      if (came.has(number)) {
        const was = came.get(number);
        return new EditMarker("came", was === undefined ? "New line" : `Before: ${was.trim()}`);
      }
      // What went from the end has no line after it.
      const lines = gone.get(number) ?? (to === view.state.doc.length ? gone.get(number + 1) : undefined);
      return lines ? new EditMarker("gone", `Removed: ${lines.map((l) => l.trim()).join("\n")}`) : null;
    },
    lineMarkerChange: (update) => update.startState.field(editsField) !== update.state.field(editsField),
  }),
  EditorView.decorations.compute([editsField, "doc"], (state) => {
    const builder = new RangeSetBuilder<Decoration>();
    for (const n of [...state.field(editsField).came.keys()].sort((a, b) => a - b))
      if (n <= state.doc.lines) builder.add(state.doc.line(n).from, state.doc.line(n).from, Decoration.line({ class: "cm-came" }));
    return builder.finish();
  }),
];

/** The words of the expression language, which YAML takes for plain text. */
const WORD = Decoration.mark({ class: "cm-word" });
const PROSE = /^\s*(?:-\s+)?(?:#|description:|name:|path:)/;
const words = new MatchDecorator({
  regexp: /(?<=^|[|\s'"(])(?:emit|filter|distinct|let|and|or|not|if|then|else|match|trace)(?=\s)(?!\s*:)/g,
  decorate: (add, from, to, _, view) => {
    // In a note or a name they are words like any other.
    if (!PROSE.test(view.state.doc.lineAt(from).text)) add(from, to, WORD);
  },
});
const markWords = ViewPlugin.fromClass(
  class {
    decorations: DecorationSet;
    constructor(view: EditorView) {
      this.decorations = words.createDeco(view);
    }
    update(update: ViewUpdate) {
      this.decorations = words.updateDeco(update, this.decorations);
    }
  },
  { decorations: (plugin) => plugin.decorations },
);

const colours = HighlightStyle.define([
  { tag: [tags.propertyName, tags.definition(tags.propertyName)], color: "var(--yaml-key)", fontWeight: "500" },
  { tag: tags.comment, color: "var(--text-3)", fontStyle: "italic" },
  { tag: [tags.string, tags.special(tags.string), tags.content], color: "var(--text)" },
  { tag: [tags.number, tags.bool, tags.null], color: "var(--draft-text)" },
  { tag: [tags.separator, tags.punctuation, tags.brace, tags.squareBracket], color: "var(--text-3)" },
]);

export function YamlPane({
  text,
  onChange,
  onSelect,
  onUndo,
  onRedo,
  readOnly,
  jump,
  about,
  fieldsOf,
  label = "Pipeline YAML",
  before,
  ...notes
}: Notes & {
  text: string;
  onChange: (text: string) => void;
  onSelect: (stage: string) => void;
  onUndo: () => void;
  onRedo: () => void;
  readOnly: boolean;
  /** Changes when the selection was made elsewhere and should come into view. */
  jump: number;
  /** What to say about a word at a step, if it is a field. `of` is the word
   * before its dot. */
  about?: (stage: string, word: string, of?: string) => Promise<string | undefined>;
  /** The fields that a step hands on, to offer while someone types. */
  fieldsOf?: (stage: string) => Field[];
  label?: string;
  /** The saved text, to mark the lines that differ from it. */
  before?: string;
}) {
  const place = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView>(undefined);
  const latest = useRef({ onChange, onSelect, onUndo, onRedo, notes, text, about, fieldsOf });
  latest.current = { onChange, onSelect, onUndo, onRedo, notes, text, about, fieldsOf };
  // A half typed file has no steps, but the ones before it still help.
  const known = useRef(notes.pipeline);
  if (notes.pipeline) known.current = notes.pipeline;

  useEffect(() => {
    const now = () => latest.current;
    const editor = new EditorView({
      parent: place.current!,
      state: EditorState.create({
        doc: now().text,
        extensions: [
          endings.of(EditorState.lineSeparator.of(ending(now().text))),
          EditorView.clipboardInputFilter.of((pasted, state) => pasted.replace(/\r\n?|\n/g, state.lineBreak)),
          EditorState.readOnly.of(readOnly),
          EditorView.contentAttributes.of({ tabindex: "0", "aria-label": label, "aria-describedby": "yaml-keys" }),
          lineNumbers(),
          markEdits,
          markWords,
          drawSelection(),
          highlightActiveLine(),
          // The bar with the chosen records can lie over the editor.
          EditorView.scrollMargins.of((editor) => {
            const bar = document.querySelector(".picked-out.on")?.getBoundingClientRect();
            const top = editor.scrollDOM.getBoundingClientRect().top;
            return bar && bar.top <= top && bar.bottom > top ? { top: bar.bottom - top } : null;
          }),
          bracketMatching(),
          indentOnInput(),
          highlightSelectionMatches(),
          search({ top: true }),
          yaml(),
          syntaxHighlighting(colours),
          marks,
          hoverTooltip(
            async (editor, at) => {
              const word = editor.state.wordAt(at);
              const line = editor.state.doc.lineAt(at).number;
              // After a dot stands a field of the input before it, or a function.
              const lead = word ? editor.state.sliceDoc(editor.state.doc.lineAt(at).from, word.from) : "";
              const of = /([\w$]+)\.$/.exec(lead)?.[1];
              const stage = now().notes.pipeline?.stages.find((s) => line >= s.firstLine && line <= s.lastLine);
              const says = word && stage && (await now().about?.(stage.name, editor.state.sliceDoc(word.from, word.to), of));
              if (!says) return null;
              return {
                pos: word.from,
                end: word.to,
                above: true,
                create: () => {
                  const dom = document.createElement("div");
                  dom.className = "cm-about";
                  dom.textContent = says;
                  return { dom };
                },
              };
            },
            { hideOnChange: true },
          ),
          EditorState.phrases.of({ Completions: "Names" }),
          readOnly
            ? []
            : autocompletion({
                icons: false,
                // In the order of the file, which people know.
                compareCompletions: () => 0,
                override: [
                  ({ state, pos, explicit }) => {
                    // Within a word, the rest of it would stay behind the name.
                    if (/[\w$-]/.test(state.sliceDoc(pos, pos + 1))) return null;
                    const fields = now().fieldsOf;
                    const found = known.current && fields && offers(state.doc.sliceString(0, pos, "\n"), known.current, fields, explicit);
                    return found ? { from: found.from, options: found.names.map(({ name, about }) => ({ label: name, detail: about })) } : null;
                  },
                ],
              }),
          // Undo belongs to the whole workspace, so a form change and a typed
          // one are undone in the order they were made.
          keymap.of([
            { key: "Mod-z", run: () => (now().onUndo(), true), preventDefault: true },
            { key: "Mod-Shift-z", run: () => (now().onRedo(), true), preventDefault: true },
            { key: "Mod-y", run: () => (now().onRedo(), true), preventDefault: true },
            { key: "Tab", run: acceptCompletion },
            indentWithTab,
            ...searchKeymap,
            ...defaultKeymap,
          ]),
          EditorView.updateListener.of((u) => {
            const outside = u.transactions.some((t) => t.annotation(Transaction.userEvent) === "klinx");
            if (u.docChanged && !outside) now().onChange(u.state.sliceDoc());
            if (u.selectionSet && !outside && u.view.hasFocus) {
              const at = u.state.doc.lineAt(u.state.selection.main.head).number;
              const { pipeline, selected } = now().notes;
              const stage = pipeline?.stages.find((s) => at >= s.firstLine && at <= s.lastLine);
              if (stage && stage.name !== selected) now().onSelect(stage.name);
            }
          }),
        ],
      }),
    });
    view.current = editor;
    return () => editor.destroy();
  }, [readOnly]);

  useEffect(() => {
    const editor = view.current!;
    const old = editor.state.sliceDoc();
    if (old === text) return;
    const outside = Transaction.userEvent.of("klinx");
    // An earlier version can have other line endings than the saved one.
    const lines = ending(text);
    if (lines !== editor.state.lineBreak)
      return editor.dispatch({
        changes: { from: 0, to: editor.state.doc.length, insert: Text.of(text.split(lines)) },
        effects: endings.reconfigure(EditorState.lineSeparator.of(lines)),
        annotations: outside,
      });
    // Replace only what differs, so the cursor and scroll position stay.
    let from = 0;
    while (from < old.length && from < text.length && old[from] === text[from]) from++;
    let end = 0;
    while (end < Math.min(old.length, text.length) - from && old[old.length - 1 - end] === text[text.length - 1 - end]) end++;
    if (old[from - 1] === "\r") from--;
    if (end && old[old.length - end] === "\n") end--;
    editor.dispatch({
      changes: { from: units(old, from), to: units(old, old.length - end), insert: editor.state.toText(text.slice(from, text.length - end)) },
      annotations: outside,
    });
  }, [text]);

  useEffect(() => {
    view.current!.dispatch({ effects: setEdits.of(before === undefined || before === text ? NONE : edits(before, text)) });
  }, [before, text]);

  const { selected, pipeline, counted, stale, failed, problems } = notes;
  useEffect(() => {
    view.current!.dispatch({ effects: setNotes.of({ selected, pipeline, counted, stale, failed, problems }) });
  }, [text, selected, pipeline, counted, stale, failed, problems]);

  useEffect(() => {
    const editor = view.current!;
    const stage = latest.current.notes.pipeline?.stages.find((s) => s.name === latest.current.notes.selected);
    if (!stage || editor.hasFocus || stage.firstLine > editor.state.doc.lines) return;
    editor.dispatch({ effects: EditorView.scrollIntoView(editor.state.doc.line(stage.firstLine).from, { y: "start", yMargin: 48 }) });
  }, [jump]);

  return (
    <>
      <div ref={place} className="yaml" />
      <p id="yaml-keys" className="yaml-keys">
        {readOnly ? "" : fieldsOf ? "Names are offered as you type, or with Ctrl and Space. Enter or Tab takes one. " : ""}Tab indents. To leave the editor with the keyboard, press Escape{!readOnly && fieldsOf ? ", twice while names are offered," : ""} and then Tab.
      </p>
    </>
  );
}
