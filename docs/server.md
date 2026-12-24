# Workspace server

`klinx-server` lets a browser client open, compile, save and version Clinker pipelines without a desktop install. It runs on Linux only: file access relies on `openat2` directory handles. The browser client is in [`web/`](../web/README.md).

On x86 the server needs a processor with AVX2 and ADX (roughly 2015 or later). On ARM it needs the AES, PMULL and SHA2 extensions. It checks at startup and refuses to run without them.

## Modes

Build with `cargo build --locked -p klinx-server`. `STATIC` is a built browser client, such as `web/dist`, read once at startup:

- `index.html`, whose `<html>` tag has at least one attribute, such as `lang="en"`. The server adds `data-workspace` and, except in local mode, `data-auth` to that tag so the page knows how to sign in.
- An `assets/` directory. Only `.js`, `.css`, `.wasm` and `.woff2` files directly inside it are served.

| Mode | Command | Use |
|---|---|---|
| Demo | `klinx-server --demo STATIC` | Compile bundled examples. No sign-in, no files. |
| Local | `klinx-server --local STATIC FILE CHECKOUT...` | The named document in each checkout, with a private token file for each. The first checkout also exposes `catalog.yaml`, for testing. |
| Sign-in | `klinx-server --oidc STATIC CONFIG.json` | OpenID Connect accounts, each bound to its own checkout. |

All three listen on loopback. Keep demo and local modes on a trusted machine. Checkouts must be private to one server process, and the static directory must sit outside them.

`--local-history` is local mode plus committed history. `--visitor` is sign-in mode restricted to the disposable public demo's fixture accounts.

`klinx-server compare-json` writes a comparison of two committed pipelines and exits.

## Schema files

A file named `*.schema.yaml` or `*.schema.yml` in the catalog is a list of fields that several pipelines can name in place of their own (`schema: orders.schema.yaml`). The client opens one as a form or as YAML and lists the pipelines that use it.

- `schema-check` takes the draft of one such file and compiles every catalog pipeline that names it, once with the saved file and once with the draft. The reply gives the text of each and what is wrong with it before and after, so the person saving it sees which would stop working. It can take drafts of some of those pipelines (`pipelines`) and the new names of fields (`renames`). `kept` then says whether the draft of a pipeline has the same steps, fields and links between them, apart from those names. A pipeline is also said to stop if an output would write a column that its list no longer has and its format needs, or if an input splits a column that no longer is one of its files. Channels are not looked at, although one can change a step in a way that no longer fits the list; `channel-check` finds those once the list is saved. It writes nothing. A pipeline that needs more than schema files is marked `unchecked`. `partial` means that some files could not be read, or that more pipelines use the file than one reply names.
- `schema-save` saves a list with the pipelines that change with it, for editors only. It checks that no file changed since it was read before it writes any, writes the list last, and puts back what it wrote if a later file cannot be written. A server that stops halfway can leave some of the pipelines changed.
- A schema file is created only at a path that the operator set aside in `create_pipelines`. The fields of an open pipeline can be saved to one, but not the text of a whole pipeline.
- In a linked repository the paths in a pipeline start at the workspace folder.

## Channels

A channel is one customer, site or account that runs the pipelines of a workspace with settings of its own. Its files and those of its groups are the ones the Clinker command line uses, listed in the nearest `clinker.toml` above the open pipeline. A workspace can have thousands, so the client never asks for all of them.

- `channels` returns up to 50 channels that run the open pipeline. A query can hold words to find in names and labels, a setting that the channel changes, and the last name of the page before. The reply counts all matches and says what they change. With a setting, it also lists the 50 most frequent `values` that the channels give it, and `value` limits the search to one of them. The value is the one that counts for the open pipeline: that of the channel's own file, unless the manifest fixes it. Values that come from a group are not among them.
- The first request reads the files of every channel, which takes about 3 seconds for 5,000 in a debug build. The server keeps a summary of up to 64 MiB for each checkout, and later requests read only files that changed. It looks for changes at most every two seconds.
- `channel` returns what one channel changes and the revision of everything its run reads. A compile for that channel names both (`channel` and `inputs_revision`) and is refused as stale when one of those files changed since. A test names only the channel, and uses its files as they are. Both take `channel_text`, an unsaved text of the channel's file for the pipeline, and use it in place of the saved one.
- `channel-check` compiles a draft for the channels that a query finds, to tell for which of them it could not start. One request does up to 200, or as many as a worker manages in two seconds, and returns the last name, so the client asks again until there are no `more`. The server keeps nothing in between: a client that stops asking ends the check. Checks of all users take turns on one of the two compilers, and a request that finds none free is refused as unavailable. The reply groups the `findings`: `fails` with the message of the engine, `unsure` for what cannot be found out here, and `unused` for variables that the pipeline does not have. Messages that differ only in the name of the channel share a `key`. Each channel is checked with its saved files as they are at that moment, and no records are read. For 5,000 channels and a pipeline of four steps it takes about 20 seconds in a debug build.
- `channel-save` writes the channel's file for the open pipeline, for editors only. It is refused as a conflict when the file changed since it was read.
- `channel-create` adds a channel that runs the open pipeline, with a name and labels. It writes the channel's manifest and an empty file for the pipeline, because the engine needs one for each pipeline that a manifest names. It then adds one line to `clinker.toml`, and removes the new files if that fails.
- Changes apply in the order of the command line: groups by priority, then the channel, then its file for the pipeline. A channel that does not fit the draft is refused with the message of the engine. A variable that the channel's file for the pipeline sets, and that the pipeline does not have, is listed as `unknown`, because the engine passes over it.
- A run for a channel reads more than the channel: every pipeline that its manifest names, with their shared steps, and every entry of `clinker.toml`. The server gives the worker the text of those pipelines, so a mistake in one of them stops the channel here as it does in a real run.
- An entry of `clinker.toml` that leads nowhere, repeats another or has an invalid name stops every run in the workspace, also one without a channel. `channels` returns the reason as `stopped`, and `channel-check` finds it for each channel. A compile without a channel does not look at the other entries.
- The engine opens the files of the inputs and outputs that the pipeline itself has, and only then applies the steps that a channel changes. An input or output that a channel adds stops the run, and so it does here. For one that a channel replaces or removes, the run mixes the old and the new, so it is refused here and `unsure` in the check.
- Folders that `clinker.toml` names for the engine's own use, such as `[storage.spill] dir`, are on the machine that runs the pipeline. A run stops when one is missing, and nothing here can tell.
- The engine takes no links in the folder of a channel or of the groups, so a channel with one is refused. The server does not open folders with a part that begins with a dot, nor files over 1 MiB, although the engine does. A channel that needs one cannot be shown or tested, and the check calls it `unsure`.
- A pipeline that runs shared steps for a channel is refused for now.
- Local mode and linked repositories always allow reading channels. In sign-in mode an account's own checkout does with `"channels": true`, because the reply shows settings of every channel. Changing or adding one also needs `"edit_channels": true` there, which includes reading. Channels of a linked repository cannot be changed yet. The files of channels and groups are not among the pipelines of a linked repository.

## Sign-in configuration

Register a public client using the authorization code flow, S256 PKCE and RS256 ID tokens, with redirect URI `http://127.0.0.1:PORT/api/oidc/callback`. Keep the configuration file private and outside the checkouts.

```json
{
  "issuer": "http://127.0.0.1:8180/realms/test",
  "client_id": "klinx",
  "port": 4175,
  "path": "customer_etl.yaml",
  "accounts": [
    {
      "subject": "subject-from-provider",
      "root": "checkouts/first",
      "history": true,
      "pipelines": ["billing.yaml"],
      "create_pipelines": ["orders/new.yml"]
    }
  ]
}
```

Sign-in mode reads trusted certificate authorities from `/etc/ssl/certs/ca-certificates.crt`, even for an `http` issuer, and does not start without that file. Debian, Ubuntu and Alpine provide it in the `ca-certificates` package; other distributions may need a link to their own bundle.

Unknown keys are rejected. Access depends on the issuer and exact subject. Names and email addresses grant nothing. `history` permits reading committed versions, `pipelines` adds existing files, `create_pipelines` names files an editor may create, `channels` permits reading every channel of the workspace, and `edit_channels` lets an editor also change and add them. Optional `group_roles`, `github`, `tangled` and `public_origin` settings cover roles, repository accounts and an HTTPS origin. Their exact fields are the `Config` types under `crates/klinx-server/src/service/`.

## Safety boundaries

- The server binds a session to its checkout and permitted documents before touching storage.
- Saves name the version they started from. A stale save keeps both the draft and the file. If the disk fails to confirm a finished save, the server reports it as unavailable although the new text is in place; reload before saving again.
- Each compile runs in a separate process with resource limits, an empty working directory and a cleared environment. It keeps the server's user identity, so this is not a multi-tenant sandbox.
- Provider tokens are encrypted in memory with a key that lasts for one process. They are never written to disk.

## Optional record inspection

`--features debugger` compiles in stage-by-stage record inspection. Default builds do not contain it, and the browser client then shows a pipeline without its records.

### Test runs

A test run evaluates one draft on given data and keeps what every stage did, so the client can show counts, records and changes. It writes nothing to the pipeline's outputs.

| Route | Purpose |
|---|---|
| `trial/start` | Run a draft. Sources take the files sent with the request, an assigned data file, or in the demo the bundled file. |
| `trial/ask` | Ask about one run: stage totals, a page of records, a breakdown by field, one record with its input, or the difference from another run. |

The demo has the same routes under `demo/`. Conditions sent with a question narrow every stage to where the records that meet them came from, and everywhere those went, also on other branches.

- The engine runs in a limited process, as a compile does, with room for larger files: 3 GiB of memory and 60 seconds. The server adds a private output to each stage and reads those, so counts come from the engine and not from a second evaluation. An output has none of its own: records are counted as they arrive there, less those that fail and those its `sort_order` drops for want of a value. The engine reports how many records it wrote in all. If the outputs add up to anything else, a reply marks them as not fully counted (`seen: false`).
- Two runs work at a time, apart from the slots that compiles use, and at most ten are received, waiting or running. Beyond that the server answers 503. A request has two minutes to send its files.
- Every record this run lists as an error is kept with its reason, value, source row and fields, and can be read in pages. The client lists them under Rejected, next to the records held back by filters, repeats, look-ups, removed groups and splits. Errors the pipeline names no file for are included and marked as listed nowhere, also where only some sources name one.
- When one failure withholds a whole group or file, stages cannot be counted. The rejected records can still be read.
- `validations:` blocks are accepted by Clinker but not run (rustpunk/clinker#1336). The client says so instead of implying the checks passed.
- Runs stay in memory until 30 minutes after they were last read, give or take a minute, or until the session signs out. A session keeps the last eight for a document. One run may use 512 MiB and all runs together 1 GiB, and the oldest go first. A larger run is refused with a reason.
- An engine that runs short of memory writes to the worker's private directory, and so does a split output, whose files are discarded. A run whose directory grows past 1 GiB or 20,000 files is stopped and refused. The server removes that directory when the run ends, even if it had to stop the worker. A server asked to stop does so too.
- Test files together must be under 32 MB, and at most 500.
- A test file is sent as text. One that is not UTF-8 is sent with `latin1: true`, where each character stands for the byte of the same number, so the engine reads the file as it is. A character above 255 is refused. Data files assigned on the server must be UTF-8.
- A source can read several files. The engine's own search chooses among those sent, by `glob`, `regex`, `paths`, `exclude`, age, size, order and number. It needs their folders for that, which a browser does not tell, so the test puts each file in one that fits the pattern. Where a pattern leaves the folder open, as `./in/*/a.csv` or any `regex` does, the test tries up to 32 folders that the pattern names or allows, and the reply marks the source as `guessed`. A real run can then read other ones of the files, or in another order, and rules that read `$source.file` or `$source.path` can give another result. The reply lists the files each source read, by the names that rules see as `$source.file`, and those it left out. A `path` takes a file of any name. The test is refused, with the stage and the reason, if no file fits, no folder is found in which one does (`folder`), a listed file is missing, a `path` is given several files, two listed files differ only in their folder, several files are ordered by when they were made, or a source goes by the age of its files and that is not known, as for data kept on the server. A source whose age limit counts from the start of the run, such as `modified_after: 1h`, has `by_time: true`, because a later run can choose other files. The engine holds an `exclude` against a path that begins with the folder of the pipeline as it was typed on the command line. A test does as for a run that is started in that folder, and marks the source as `by_start` if `./name.yaml` or a run from the folder above would read other files. A source with a `regex` always has this mark, because the engine finds no files for one when the pipeline is started as `clinker run name.yaml`. It does when it is started as `./name.yaml` or from another folder. A browser tells ages in milliseconds, so a source that is `sort_by: modified` and has two files of the same one is marked as `tied`.
- A pipeline that needs more than its own text is refused, and the reply names the stage: shared steps, remote data, a `path` that leaves the pipeline's folder with `..`, rules in other files, and values from the environment (`${NAME}`).
- Inputs and outputs can be on a drive outside the pipeline's folder. The server never looks there: a compile needs no files, and a test uses those sent. A `path` that begins at the top of the disk, and a `glob` that begins there or with `../`, are taken as the command line takes them. A real run with such a `path` needs `--allow-absolute-paths`, and the form says so. A `regex` only finds files in the pipeline's own folder and those inside it, because that is all the engine searches. Windows paths work the same way, from a drive (`Z:\orders\*.csv`) or from a shared folder (`\\server\orders\*.csv`), although the server runs on Linux. `Z:orders.csv`, `\orders.csv` and paths that begin with `\\?\` are refused. Replies show the paths as the pipeline writes them. While a test runs, `$source.file` has `/` before the name of the file instead of `\`, so that `file_name()` and the like work; a rule that looks for the last backslash itself gives another result than on Windows. An `exclude` needs `/` on Windows too, because the engine compares it that way.
- Sources and outputs can take their fields from a schema file. The client sends its text with each compile and test request, as `schemas`: up to 16 files, 512 KiB together, by the path that the pipeline names. The worker reads no file, so a draft of a schema can be tried before it is saved. A path without a text, or a text that is no schema, is a diagnostic in a compile reply. A test is refused as `schema`, with the stage, the path and what is wrong.
- What the command line checks around a run is checked here too. A pipeline needs an output, and each output path must name a file once its `{tokens}` are filled in. A run also fails if two of its files get the same name, counting every part of a split output, the errors files and the `write_meta` files, if an errors file that gets a record names a folder, if the naming rule of a split output puts parts in a folder that no output names, or if it writes more than 4,096 files. A test cannot tell whether the folders exist where the pipeline really runs, or whether files are already there, apart from the source files. File names that are close to the longest a disk allows are refused.
- Values are shown as the engine's JSON output writes them. A CSV file can spell the same value in another way: `4.0` is written there as `4`, and a date and time with a `T` between the two.
- Whether a draft failed is read from a second run of it without the added outputs, because those outputs can change that. They count towards limits on the share of failed records, and the engine works differently behind a step that several others read. Only that second run makes every part of a split output, because each is a file on the disk. A pipeline that rejects whole groups or files needs a third run, which lists every rejected record. Each run has a worker of its own, because the engine compares `memory.limit` with the memory of its whole process. All of them share the 60 seconds one test may take. A test that runs short of memory or disk space is refused, and never described as a failure of the draft. So is one in which the engine crashes or only the added outputs fail (`engine`), and one in which a step gives a value that the added outputs cannot write, such as infinity inside a list, or a field `a` next to a field `a.b` that the schema of its source does not list (`unwritable`). A draft that goes by an order that is not fixed, or by a value that is new in every run, can fail in one of these runs and finish in another, which is refused as `varies`. So is one in which records of a group fail only in the run that counts the stages.
- In a pipeline with a `correlation_key`, or one that rejects whole files, the engine withholds every record of a group in which one fails. Stage counts would then be wrong, so the run is refused and the reply names the first failure.
- A total that cannot be worked out, such as a weighted average whose weights add up to zero, can end a run of the pinned engine even under `strategy: continue`. That happens behind a step that only the grouping reads, and the reply then reports the failure. Elsewhere the engine leaves out other groups as well, and not the same number each time. A reply marks that stage and every stage after it, also through a look-up, with `varies: "total"` and `seen: false`. A comparison of two versions reports them as `unknown` instead of as changed.
- The engine does not fix the order in which records leave some steps, such as a grouping or an interleaved merge without a seed. A later step that goes by that order can give other records in another run: for example one that keeps the first of its repeats, a window, a list of collected values, a grouping by time, or a look-up that takes the first match. A reply marks that stage and every stage after it with `varies: "order"` and `seen: false`. If an init step sets a variable from such records, the stages that read the variable are marked too. A comparison reports all of them as `unknown`. Every other stage has `varies: null`.
- What varies can also change which records are rejected and whether the run fails, so one test cannot settle that. The totals, the errors and the `together` refusal then have a `varies` of their own, and the client says that another run can end differently. Besides the two values above it can be `time`, when a stage has `by_time: true` (see below). It is `order` as well when a limit on failed records is used with an interleaved merge without a seed, because the engine compares the errors so far with the records read so far, and when a split output ends the run on an oversized group and its records arrive in no fixed order.
- An added output is one more reader of a stage, and the engine finishes a stage before it serves a second one. That can change `$source.count`, which has no value while a source is being read and holds the total afterwards. A draft with a step that uses it is refused as `source_count`, and the reply names the step.
- The engine finds the file of a source or an output by the `name` in its `config`, and its records by the name of the step. If the two differ, a real run can publish an empty file or the records of another output. Such a draft is refused as `names`, and the reply names the step.
- The engine looks several inputs of one step up one after the other and applies `on_miss` to the last look-up only. A record that finds nothing in an earlier one is left out, whatever `on_miss` says. Which records found something is therefore told only for a step with one looked-up input (`matched` and `unmatched`). With more, those that go on are `passed`.
- Some values are new in every test: the time of the run (`now`, `$pipeline.start_time`, `$source.ingestion_timestamp`) and its ids (`$source.batch`, `$pipeline.execution_id`, `$pipeline.batch_id`). A comparison leaves out fields worked out from them, also by way of a variable that an init step sets, and names those that a stage sets in `timed`. If nothing else there differs, the change is `time`. A stage where such a value decides which records stay or fail, and every stage after it, has `by_time: true` and is compared as `unknown`. It decides which ones fail where it is a divisor, where it is turned into another type (unless that is sure to go the same way in every run, such as a number for the hour), or where it settles whether something that can fail is worked out at all. That a number, a text or a list can grow past the limits of the engine is not looked at. A run that fails stops every stage wherever it is, so when it might as well have finished (`varies`), each stage with a difference is `unknown`.
- A step can read a split by its bare name if it is named like one of the branches, and the same holds for the records a `cull` removes. A reply always names the output that each input reads. A step that is added or removed keeps every other step on the output it read, or the client refuses the change.
- A comparison covers the records that reach an output, not its settings, such as the fields it leaves out or the format it writes. Nor does it cover which records are rejected. The client says so, and names the outputs whose settings changed. With `include_unmapped: false` it also names an output when the last step before it now sets other fields, because the engine writes only the fields that this step sets, or every field if it sets none.
- A comparison reports a stage that differs as `failed` if either run fails, because a failed run does not finish its stages.
- A comparison reports a stage as `uncounted` if either run could not count all of its records (`seen: false`).
- A reply marks a stage `followed: false` when the conditions sent cannot be answered there, for example past a look-up for conditions on the looked-up records.
- Anyone who can edit a pipeline can test it. The `open` reply has `tests: true` where that is allowed. A pipeline opened from a linked repository runs only on files the person testing chooses. It cannot use data files assigned on the server, or see which there are, and asking for one is refused. The sample repository of the public demo is the one exception, because its data is part of the demo.
- The engine groups the records of each file apart, also after a merge, so one value of `group_by` can give a group for each file. It groups all files together under a `time_window`, when `group_by` leaves out a `correlation_key` field, and behind another grouping, a `reshape` or an envelope that joins files. Behind some steps, such as a look-up or a `reshape`, the pinned engine also gives a grouping without `group_by` an extra row with no total for each further file. The counts are those of a real run in all these cases, and the client says when a grouping keeps files apart.
- Grouping by time keeps complete totals, but the records behind each group are not known, nor which records fall in no window at all. Records too late for their time window are listed as errors under either strategy.
