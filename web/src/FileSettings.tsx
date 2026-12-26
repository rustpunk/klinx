// What a step has to know about its file besides the fields: its format, and the
// settings that this format has.
import type { FormProps } from "./StageForm";
import { KINDS } from "./outputs";
import type { Kind } from "./outputs";
import { Entry, Line, Pick } from "./parts";
import { recordKinds, setOption } from "./schemas";
import { at, stated, string } from "./yaml";
import type { Mapping } from "./yaml";

type Setting = {
  key: string;
  label: string;
  /** What Clinker does if the file does not say. */
  usual: string;
  /** Values to choose from. The rest are typed. */
  options?: readonly (readonly [string, string])[];
  hint?: string;
  /** Why a typed value is not used. */
  check?: (value: string) => string | undefined;
  /** Shown only where it is set. */
  rare?: boolean;
};

const ENCODING: Setting = {
  key: "encoding",
  label: "Letters are in",
  usual: "utf-8",
  options: [
    ["utf-8", "UTF-8"],
    ["iso-8859-1", "ISO-8859-1 (Latin-1)"],
  ],
};
const SEPARATOR: Setting = {
  key: "delimiter",
  label: "Between values",
  usual: ",",
  options: [
    [",", "a comma"],
    [";", "a semicolon"],
    ["\t", "a tab"],
    ["|", "a vertical bar"],
  ],
};
const LINE_END: Setting = {
  key: "line_separator",
  label: "After each record",
  usual: "lf",
  options: [
    ["lf", "a new line"],
    ["cr_lf", "a new line as Windows writes it"],
    ["none", "nothing, all have one length"],
  ],
};
const PREFIX: Setting = { key: "attribute_prefix", label: "Before attributes", usual: "@", hint: "What the name of a field begins with if its value is an attribute of an element." };
const most = (key: string, label: string, usual: string): Setting => ({ key, label, usual, check: (v) => (/^[1-9]\d*$/.test(v) ? undefined : "Enter a whole number.") });
const path = (by: string) => (v: string) => (v && v.split(by).some((part) => !part.trim()) ? `Put one ${by === "." ? "dot" : "slash"} between two names.` : undefined);
const element = (v: string) => (/^[\p{L}_][\p{L}\p{N}_.-]*$/u.test(v) ? undefined : "Use letters, numbers, dots, _ and -.");

const READ: { [format: string]: Setting[] } = {
  csv: [
    {
      key: "has_header",
      label: "First row",
      usual: "true",
      options: [
        ["true", "holds the field names"],
        ["false", "is a record"],
      ],
    },
    SEPARATOR,
    { key: "quote_char", label: "Around values", usual: '"', rare: true },
    ENCODING,
  ],
  json: [
    {
      key: "format",
      label: "The file is",
      usual: "",
      options: [
        ["", "whatever Clinker finds"],
        ["array", "one list of records"],
        ["ndjson", "one record on each line"],
        ["object", "records inside one value"],
      ],
    },
    { key: "record_path", label: "Records are in", usual: "", hint: "The names around the list of records, with a dot between two of them. Empty if there are none.", check: path(".") },
  ],
  xml: [
    { key: "record_path", label: "Each record is", usual: "", hint: "The elements from the outermost one down to the record, with a slash between two of them.", check: path("/") },
    PREFIX,
    {
      key: "namespace_handling",
      label: "Names like ns:id",
      usual: "strip",
      rare: true,
      options: [
        ["strip", "lose what is before the colon"],
        ["qualify", "stay as they are"],
      ],
    },
  ],
  fixed_width: [LINE_END],
  x12: [most("max_elements", "Most values in a segment", "32"), ENCODING],
  edifact: [most("max_elements", "Most values in a segment", "32")],
  hl7: [most("max_fields", "Most values in a segment", "64")],
  swift: [most("max_fields", "Most fields in a message", "10000")],
};

const WRITTEN: { [format: string]: Setting[] } = {
  csv: [SEPARATOR, ENCODING],
  json: [
    {
      key: "format",
      label: "The file is",
      usual: "array",
      options: [
        ["array", "one list of records"],
        ["ndjson", "one record on each line"],
      ],
    },
    {
      key: "pretty",
      label: "Written",
      usual: "false",
      options: [
        ["false", "without spaces"],
        ["true", "with a new line for each value"],
      ],
    },
  ],
  xml: [
    { key: "root_element", label: "Name of the whole", usual: "Root", check: element },
    { key: "record_element", label: "Name of each record", usual: "Record", check: element },
    PREFIX,
  ],
  fixed_width: [LINE_END],
};

const settingsOf = (kind: string, format?: string) => (kind === "source" ? READ : kind === "sink" ? WRITTEN : {})[format ?? ""] ?? [];

/** Settings of the file that have a line of their own in the form. */
export const covered = (kind: string, format?: string) => settingsOf(kind, format).map((s) => s.key);

const INPUTS: { [k in Kind]?: string } = { json: "JSON", fixed_width: "Text in columns" };

/** The format that a source reads. Its fields fit this one only. */
export function Format({ config }: { config?: Mapping }) {
  const format = string(config, "type");
  if (!format) return null;
  const several = recordKinds(at(config, "schema"))?.length;
  return (
    <Line label="Kind of file">
      <span>
        {INPUTS[format as Kind] ?? KINDS.find(([k]) => k === format)?.[1] ?? format}
        {!!several && ", with several kinds of record"}
      </span>
    </Line>
  );
}

export function FileSettings({ stage, text, onEdit, onYaml }: FormProps) {
  const { config, kind } = stage;
  const options = at(config, "options");
  if (!config) return null;
  return (
    <>
      {settingsOf(kind, string(config, "type")).map(({ key, label, usual, options: choices, hint, check, rare }) => {
        const value = stated(config, usual, "options", key);
        if (rare && !at(options, key)) return null;
        // An empty text can be a choice of its own, as for attributes.
        const put = (v: string) => onEdit(setOption(text, config, key, !v && !usual ? undefined : v));
        return (
          <Line key={key} label={label}>
            {choices ? (
              <Pick label={label} value={value} options={choices} onChange={put} />
            ) : value === undefined ? (
              <button className="link" onClick={onYaml}>
                Set in the YAML
              </button>
            ) : (
              <Entry label={label} value={value} code check={check} onApply={(v) => put(v.trim())} />
            )}
            {hint && <span className="hint">{hint}</span>}
          </Line>
        );
      })}
    </>
  );
}
