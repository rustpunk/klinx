# Klinx browser client

Shows what a Clinker pipeline does to its records, step by step, and edits the pipeline through forms or its YAML. `klinx-server` serves it and does all the work that needs the engine, files or Git.

## Run it

```bash
cargo build --locked -p klinx-server --features debugger
cd web
npm ci
npm run build
../target/debug/klinx-server --demo dist
```

Open the address it prints. To work on your own pipeline, use `--local` instead of `--demo`. [docs/server.md](../docs/server.md) describes each mode.

## Check it

```bash
npm run build   # type check and bundle
npm test        # editing rules, then every screen against the real server
```

`KLINX_SERVER` names another server binary. `KLINX_CHROMIUM` names an installed Chromium, otherwise run `npx playwright install chromium` once.

## How it fits together

| File | Purpose |
|---|---|
| `Workbench.tsx` | The page: what the test found, its views, and the details of the open step |
| `Journeys.tsx` | How many records went each way, and the choice of one of those ways |
| `Choice.tsx` | Which records the numbers are about, and the way back to all of them |
| `Steps.tsx`, `lanes.ts` | The list of stages, with the open one's details in place. `lanes.ts` is the rail for branches and joins where records were not counted |
| `strands.ts`, `Strands.tsx` | The lines beside the steps. Each stands for up to so many records that went the same way. `strands.ts` is the whole layout and draws nothing |
| `Flow.tsx` | The dots that go along those lines: all records for a moment or until stopped, or the one that is followed |
| `Graph.tsx`, `layout.ts` | The same stages as cards from left to right, with what happened to the records on each card and the lines between them. `layout.ts` is the whole layout; it uses no library |
| `girth.ts` | How thick the lines of the graph are, and where they lie when several meet at a card |
| `Holo.tsx` | The same stages in 3D: names, pointer, keyboard and what is said beside the picture. Fetched when it is first opened |
| `solids.ts` | Which block and which stream stands where, how high it is, and which records an edit moved. It is the whole layout and draws nothing |
| `scene.ts` | Draws those solids with WebGL 2 and moves them. It uses no library and knows nothing about pipelines |
| `orbit.ts`, `tags.ts` | The camera of the 3D view, and which names it shows and where |
| `Inside.tsx` | What happens inside shared steps: the steps of one call with the same views, and the way back out |
| `lineage.ts` | The way of one field through the whole pipeline |
| `correlation.ts`, `Correlation.tsx`, `KeyForm.tsx` | Records that are written together or not at all: how a correlation group is named and followed, the overview with its costs and causes, the lines in Rejected, and the fields of the key in the form of a source |
| `StageForm.tsx`, `AddStep.tsx` | Forms for one stage and for a new one |
| `FileSettings.tsx` | The format of a file and the settings that each format has, for inputs and outputs |
| `Formula.tsx` | The box for an expression: fields to insert, ways to begin, and what it gives for the test data before it is applied |
| `faults.ts` | What a message of the engine means, in plain words |
| `fields.ts` | The fields of each step while a draft has a problem, from the last version that compiled and what the text changed since |
| `formats.ts`, `start.ts`, `PickFile.tsx`, `NewPipeline.tsx` | Which format a file has, and a pipeline or an input step from it |
| `mixed.ts`, `Kinds.tsx`, `Marks.tsx` | A new file with several kinds of record: which lines belong together, what each kind is for, and where its values start |
| `FileButton.tsx` | The button that chooses files. On the public demo it says beside itself that they go to its server, and takes none before the person agrees |
| `outputs.ts` | The formats an output can write, and the settings each one needs |
| `ChannelCheck.tsx` | Checking a draft for many channels, a part at a time |
| `Channels.tsx`, `overlay.ts` | Choosing, adding and changing a channel, and edits to the text of its file |
| `SchemaBench.tsx`, `SchemaFields.tsx`, `schemas.ts` | The fields of a file by how it is read (by name, place or order, or for each kind of record), and a shared schema file with what a change does to the pipelines that use it |
| `renames.ts` | Where a renamed field is used in a pipeline |
| `suggest.ts` | Which fields, settings and steps can stand at a place in the YAML, for the names offered while someone types |
| `YamlPane.tsx` | The YAML, with each stage's counts above it, problems below their line, and what a field is under the pointer |
| `Details.tsx` | Records, one record, fields and the effect of a change |
| `Effects.tsx` | What a change does at each step: how many records before and after, which way they go now, and some of them |
| `Grid.tsx` | The table of records: its columns, the height of its rows, one selected value, and the keyboard |
| `nested.ts`, `Unfolded.tsx` | One row for each thing in a list inside the records: what is in a nested value, its levels, and the table that marks what a row takes from the things around it |
| `views.ts`, `Views.tsx` | How the table is set up (pinned, hidden and widened fields), the views that someone saved of it (on the server or in the browser), and which records stay on top |
| `motion.ts` | Rows and steps that slide to their new place, numbers that run to their new value, and steps that light up after an edit, unless the system asks for less motion |
| `pointed.ts` | The number or journey under the pointer or the focus, whose lines stand out while it is there |
| `Git.tsx`, `Versions.tsx`, `Repositories.tsx` | Commit and push, earlier versions, linked accounts |
| `useRuns.ts` | Tests the saved version and the draft, and compares them |
| `yaml.ts`, `edits.ts` | Edits that replace only the characters that change |
| `words.ts` | Every sentence about stages and records |

## Rules

- The YAML text is the pipeline. A form edits the text in place and leaves every other character alone. If an edit would need guessing, refuse it and point to the YAML.
- Some valid YAML cannot be shown as steps, such as a step under an anchor on a line of its own, a tagged step name or a `%YAML` directive. Say that and leave it to the YAML view. Only the engine can call a file incomplete.
- The engine decides what a pipeline means. Counts, records, types and errors come from the server.
- Name nothing after one kind of data. Stage and field names come from the pipeline.
- Say what happened to records in plain words. Say so when something is not known.
- Colors are OKLCH values in `tokens.css`. Color never carries a meaning alone.
- Meet WCAG 2.2 AA in light and dark, down to 320 pixels wide.
