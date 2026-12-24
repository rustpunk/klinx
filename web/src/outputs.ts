// What an output needs to be told for each kind of file it can write.
import type { Field } from "./Conditions";
import { isDate, isNumber } from "./pipeline";
import { list } from "./words";
import { scalar } from "./yaml";

export const KINDS = [
  ["csv", "CSV"],
  ["json", "JSON, one list"],
  ["ndjson", "JSON, one record per line"],
  ["xml", "XML"],
  ["fixed_width", "Text in columns"],
  ["x12", "X12"],
  ["edifact", "EDIFACT"],
  ["hl7", "HL7"],
  ["swift", "SWIFT"],
] as const;
export type Kind = (typeof KINDS)[number][0];

const ENDINGS: { [k in Kind]: string } = { csv: "csv", json: "json", ndjson: "jsonl", xml: "xml", fixed_width: "txt", x12: "x12", edifact: "edi", hl7: "hl7", swift: "fin" };

/** What a person fills in, by its label, with what it starts as. */
export const ASKED: { [k in Kind]?: { [label: string]: string } } = {
  xml: { "Name of the whole": "Records", "Name of each record": "Record" },
  x12: { Sender: "", Receiver: "", "Transaction set": "", "Functional group": "", Version: "004010" },
  edifact: { Sender: "", Receiver: "", "Message type": "" },
  swift: { "Basic header": "", "Application header": "" },
};

/** Each of these belongs to one kind of functional group. */
const GROUPS: { [set: string]: string } = {
  "270": "HS", "271": "HB", "276": "HR", "277": "HN", "278": "HI", "810": "IN", "820": "RA", "834": "BE", "835": "HP", "837": "HC", "850": "PO", "855": "PR", "856": "SH", "997": "FA",
};
export const groupOf = (set: string) => GROUPS[set.trim()] ?? "";

/** The fields that a file of segments has a place for, and those it needs. */
const PLACES: { [k in Kind]?: [fits: RegExp, needs: string[], such: string] } = {
  x12: [/^(seg_id|group_ref|set_ref|set_type|e\d\d)$/, ["seg_id"], "seg_id, e01 and e02"],
  edifact: [/^(seg_id|msg_ref|msg_type|e\d\d)$/, ["seg_id"], "seg_id, e01 and e02"],
  hl7: [/^(seg_id|set_ref|set_type|f\d\d(_[rcs]\d+)*)$/, ["seg_id"], "seg_id, f01 and f02"],
  swift: [/^(block|tag|value)$/, ["tag", "value"], "tag and value"],
};

export const usualWidth = (type?: string) => (isDate(type) ? 10 : isNumber(type) ? 12 : /^bool/i.test(type ?? "") ? 5 : 20);

const PLAIN = /^(string|int|float|bool|date|date_time|decimal)$/;
const NAME = /^[A-Za-z_][\w.-]*$/;

/** The settings of a new output, or what is still missing for it. */
export function output(kind: Kind, name: string, fields: Field[], given: { [label: string]: string }, widths: { [field: string]: string }, now = new Date()): { body: string } | { missing: string } {
  const is = (label: string) => (given[label] ?? ASKED[kind]?.[label] ?? "").trim();
  const quote = (all: string[]) => `[${all.map((v) => JSON.stringify(v)).join(", ")}]`;
  const lines = [`name: ${scalar(name, true)}`, `type: ${kind === "ndjson" ? "json" : kind}`, `path: ./output/${name}.${ENDINGS[kind]}`];
  const options: string[] = [];
  let left: string[] = [];
  const [day, time] = [now.toISOString().slice(0, 10).replaceAll("-", ""), now.toISOString().slice(11, 16).replace(":", "")];

  const places = PLACES[kind];
  if (places) {
    const [fits, needs, such] = places;
    const lacks = needs.filter((n) => !fields.some((f) => f.name === n));
    if (lacks.length) return { missing: `Each record becomes one line of such a file, with fields like ${such}. These records have no ${list(lacks)}. Add a step before that sets ${lacks.length > 1 ? "them" : "it"}.` };
    left = fields.filter((f) => !fits.test(f.name)).map((f) => f.name);
  }
  if (kind === "x12" || kind === "edifact") {
    for (const label of ["Sender", "Receiver"]) {
      if (!is(label)) return { missing: `Enter the ${label.toLowerCase()}.` };
      if (kind === "x12" ? !/^[\x20-\x7d]{1,15}$/.test(is(label)) || /[*:]/.test(is(label)) : is(label).length > 35) return { missing: `The ${label.toLowerCase()} is too long, or has a letter that such a file cannot hold.` };
    }
  }
  if (kind === "ndjson") options.push("format: ndjson");
  if (kind === "xml") {
    const [whole, each] = Object.keys(ASKED.xml!);
    for (const label of [whole, each]) if (!NAME.test(is(label))) return { missing: `${label}: use letters, numbers, dots, _ and -.` };
    options.push(`root_element: ${scalar(is(whole), true)}`, `record_element: ${scalar(is(each), true)}`);
  }
  if (kind === "x12") {
    const [set, group, version] = [is("Transaction set"), is("Functional group") || groupOf(is("Transaction set")), is("Version")];
    if (!/^\d{3}$/.test(set)) return { missing: "Enter the number of the transaction set, such as 850 for a purchase order." };
    if (!/^[A-Z]{2}$/.test(group)) return { missing: "Enter the two letters of the functional group, such as PO for purchase orders." };
    if (!/^\d{6}[A-Z0-9]{0,6}$/.test(version)) return { missing: "Enter the version, such as 004010." };
    options.push(
      `interchange: ${quote(["00", " ".repeat(10), "00", " ".repeat(10), "ZZ", is("Sender").padEnd(15), "ZZ", is("Receiver").padEnd(15), day.slice(2), time, "U", version.slice(0, 5), "000000001", "0", "P", ":"])}`,
      `group_header: ${quote([group, is("Sender"), is("Receiver"), day, time, "1", "X", version])}`,
      `set_type: ${JSON.stringify(set)}`,
    );
  }
  if (kind === "edifact") {
    if (!/^[A-Z]{6}(:\w+)+$/.test(is("Message type"))) return { missing: "Enter the message type, such as ORDERS:D:96A:UN." };
    options.push(`interchange: ${quote(["UNOC:3", is("Sender"), is("Receiver"), `${day.slice(2)}:${time}`, "1"])}`, `message_type: ${JSON.stringify(is("Message type"))}`);
  }
  if (kind === "swift") {
    if (is("Basic header")) options.push(`basic_header: ${JSON.stringify(is("Basic header"))}`);
    if (is("Application header")) options.push(`app_header: ${JSON.stringify(is("Application header"))}`);
  }
  const columns: string[] = [];
  if (kind === "fixed_width") {
    for (const { name: field, type } of fields) {
      const width = (widths[field] ?? String(usualWidth(type))).trim();
      if (!width) left.push(field);
      else if (!/^[1-9]\d{0,3}$/.test(width)) return { missing: `Enter the width of ${field} in characters, or nothing to leave it out.` };
      else {
        const plain = type?.replace(/\?$/, "") ?? "";
        columns.push(`  - { name: ${scalar(field, true)}, type: ${PLAIN.test(plain) ? plain : "string"}, width: ${width} }`);
      }
    }
    if (!columns.length) return { missing: "Give at least one field some places." };
  }
  if (options.length) lines.push("options:", ...options.map((o) => `  ${o}`));
  if (columns.length) lines.push("schema:", ...columns);
  if (left.length) lines.push(`exclude: [${left.map((f) => scalar(f, true)).join(", ")}]`);
  return { body: lines.join("\n") };
}

/** Whether a file of this kind says when it was made. */
export const isDated = (kind: Kind) => kind === "x12" || kind === "edifact";
/** Fields without a place in a file of segments. */
export const placeless = (kind: Kind, fields: Field[]) => (PLACES[kind] ? fields.filter((f) => !PLACES[kind]![0].test(f.name)).map((f) => f.name) : []);
