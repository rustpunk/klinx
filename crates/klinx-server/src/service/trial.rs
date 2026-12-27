//! Test runs of an unsaved draft. The records of every stage stay in memory
//! for a short time and are answered a page at a time. Nothing is written to
//! the checkout, and no authored output is produced.
use super::*;
use crate::compile::channels::{Selection, read};
use crate::compile::trial::{MAX_INPUT, Refusal, Request as Run, Upload};
use axum::extract::{FromRequest, Request};
use futures_core::Stream;
use serde::de::{Error as _, MapAccess, SeqAccess, Visitor};
use std::collections::BTreeMap;
use std::future::poll_fn;
use std::marker::PhantomData;
use std::pin::Pin;
use tokio::sync::OwnedSemaphorePermit;

mod capture;
use capture::{Capture, Clause, Name, Problem, Sort, Wanted};

/// Long enough for the largest files over a slow connection.
const UPLOAD: Duration = Duration::from_secs(120);
/// The most files one test can have, over all sources.
const MAX_FILES: usize = 500;
const MAX_SOURCES: usize = 64;
/// The most correlation keys to try in one question.
const MAX_KEYS: usize = 100;
pub(super) const LIFETIME: Duration = Duration::from_secs(30 * 60);
pub(super) const SWEEP: Duration = Duration::from_secs(60);
/// Drafts are tested often. Keep a few so a client can compare two of them.
const PER_OWNER: usize = 8;
/// Over all sessions. The oldest run makes room for a new one.
const TOTAL: usize = 64;
const TOTAL_BYTES: usize = 1024 * 1024 * 1024;
/// Over all visitors of the demo, whose host is small. Room for the largest run.
const DEMO_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, PartialEq)]
struct Owner {
    session: Option<blake3::Hash>,
    document: DocumentId,
}

struct Held {
    owner: Owner,
    capture: Arc<Capture>,
    used: Instant,
}

pub(super) struct Trials {
    held: Mutex<HashMap<String, Held>>,
    /// The bytes that all runs may take together.
    most: usize,
}

impl Default for Trials {
    fn default() -> Self {
        Self::within(TOTAL_BYTES)
    }
}

impl Trials {
    fn within(most: usize) -> Self {
        Self {
            held: Mutex::default(),
            most,
        }
    }

    pub(super) fn demo() -> Self {
        Self::within(DEMO_BYTES)
    }

    fn retain(&self, keep: impl Fn(&Held) -> bool) {
        let mut held = self.held.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|_, h| keep(h));
    }

    fn expire(&self, after: Duration) {
        self.retain(|h| h.used.elapsed() < after);
    }

    /// Nobody can read the runs of a session once it has ended.
    pub(super) fn end(&self, session: blake3::Hash) {
        self.retain(|h| h.owner.session != Some(session));
    }

    fn keep(&self, owner: Owner, capture: Capture) -> Result<String> {
        self.expire(LIFETIME);
        let mut held = self.held.lock().map_err(|_| Error::Unavailable)?;
        // The public demo has no sessions, and its visitors are told apart only
        // by the random id of their run. They share the overall limits, so a
        // busy demo can let go of a run early. The client then repeats it.
        let mine = |h: &Held| owner.session.is_some() && h.owner == owner;
        let size = capture.size();
        loop {
            let crowded = held.values().filter(|h| mine(h)).count() >= PER_OWNER;
            let used: usize = held.values().map(|h| h.capture.size()).sum();
            if !crowded && held.len() < TOTAL && used + size <= self.most {
                break;
            }
            let Some(id) = held
                .iter()
                .filter(|(_, h)| !crowded || mine(h))
                .min_by_key(|(_, h)| h.used)
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            held.remove(&id);
        }
        let id = Uuid::new_v4().simple().to_string();
        held.insert(
            id.clone(),
            Held {
                owner,
                capture: Arc::new(capture),
                used: Instant::now(),
            },
        );
        Ok(id)
    }

    fn get(&self, owner: &Owner, id: &str) -> Result<Arc<Capture>> {
        self.expire(LIFETIME);
        let mut held = self.held.lock().map_err(|_| Error::Unavailable)?;
        // One answer for "expired" and "not yours".
        let found = held
            .get_mut(id)
            .filter(|h| h.owner == *owner)
            .ok_or(Error::NotFound)?;
        found.used = Instant::now();
        Ok(found.capture.clone())
    }
}

/// Let go of expired runs also while nobody starts or reads one. Ends with
/// the server.
pub(super) async fn sweep(host: std::sync::Weak<Host>, every: Duration, after: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let Some(host) = host.upgrade() else { return };
        host.trials.expire(after);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    document: DocumentId,
    text: String,
    /// Test data by source stage. A source left out uses its default.
    #[serde(default, deserialize_with = "few_named::<_, _, MAX_SOURCES>")]
    inputs: BTreeMap<String, Data>,
    /// The schema files that the draft names, as in a compile request.
    #[serde(
        default,
        deserialize_with = "few_named::<_, _, { compile::MAX_SCHEMAS }>"
    )]
    schemas: compile::Schemas,
    /// The channel to run it for.
    #[serde(default)]
    channel: Option<String>,
    /// A draft of the file in which that channel changes this pipeline.
    #[serde(default)]
    channel_text: Option<String>,
    /// Answer with a few records of this stage only, and keep nothing. For a
    /// draft that is still being written.
    #[serde(default)]
    sample: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Data {
    /// Sent by the person testing. Used for this run only.
    Files(#[serde(deserialize_with = "few")] Vec<Upload>),
    /// A file the operator assigned to this pipeline.
    Assigned(String),
}

/// Stops at one entry too many. Millions of tiny ones fit into a request, and
/// take many times its size in memory once they are read.
fn few_named<'de, D, T, const MOST: usize>(
    from: D,
) -> std::result::Result<BTreeMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Few<T, const MOST: usize>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const MOST: usize> Visitor<'de> for Few<T, MOST> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "at most {MOST} named entries")
        }
        fn visit_map<A: MapAccess<'de>>(
            self,
            mut from: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut read = BTreeMap::new();
            while let Some((name, one)) = from.next_entry()? {
                if read.len() == MOST {
                    return Err(A::Error::invalid_length(MOST + 1, &self));
                }
                read.insert(name, one);
            }
            Ok(read)
        }
    }
    from.deserialize_map(Few::<T, MOST>(PhantomData))
}

/// The same for the files of one source.
fn few<'de, D: serde::Deserializer<'de>>(from: D) -> std::result::Result<Vec<Upload>, D::Error> {
    struct Few;
    impl<'de> Visitor<'de> for Few {
        type Value = Vec<Upload>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "at most {MAX_FILES} files")
        }
        fn visit_seq<A: SeqAccess<'de>>(
            self,
            mut from: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut read = vec![];
            while let Some(one) = from.next_element()? {
                if read.len() == MAX_FILES {
                    return Err(A::Error::invalid_length(MAX_FILES + 1, &self));
                }
                read.push(one);
            }
            Ok(read)
        }
    }
    from.deserialize_seq(Few)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    document: DocumentId,
    trial: String,
    /// The call of shared steps to ask about, by the names of the calls around it
    /// and its own. Empty for the pipeline itself.
    #[serde(default)]
    within: Vec<String>,
    #[serde(default)]
    only: Vec<Clause>,
    ask: Question,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Question {
    Stages,
    /// The one record that fits the conditions, at every stage it came to.
    Follow,
    Rows {
        stage: String,
        sort: Option<Sort>,
        #[serde(default)]
        offset: usize,
        limit: usize,
    },
    /// A few records by where they started, for the ones kept in view.
    Named {
        stage: String,
        records: Vec<Name>,
    },
    Groups {
        stage: String,
        /// Absent to let the server choose one that splits the records.
        field: Option<String>,
    },
    /// What each field of a stage holds, for all of its fields at once. One
    /// question for each would take the places of everybody else's.
    Columns {
        stage: String,
    },
    Record {
        stage: String,
        id: u32,
    },
    /// Every record a run would list as an error.
    Errors {
        /// One of the kinds listed in an earlier answer.
        kind: Option<usize>,
        #[serde(default)]
        offset: usize,
        limit: usize,
    },
    /// Correlation groups, a page at a time.
    Correlation(Wanted),
    /// How many records each of these correlation keys would hold back.
    Keyed {
        stage: String,
        by: Vec<Vec<String>>,
    },
    /// Effects of this run relative to an earlier one.
    Since(String),
}

pub(super) fn routes(routes: Router<App>) -> Router<App> {
    routes
        .route(
            "/trial/start",
            post(start).layer(DefaultBodyLimit::max(2 * MAX_INPUT as usize)),
        )
        .route(
            "/trial/ask",
            post(ask).layer(DefaultBodyLimit::max(64 * 1024)),
        )
}

pub(super) fn demo_routes(routes: Router<App>) -> Router<App> {
    routes
        .route(
            "/demo/trial/start",
            post(demo_start).layer(DefaultBodyLimit::max(2 * MAX_INPUT as usize)),
        )
        .route(
            "/demo/trial/ask",
            post(demo_ask).layer(DefaultBodyLimit::max(64 * 1024)),
        )
}

fn allowed(host: &Host, headers: &HeaderMap, document: &DocumentId) -> Result<Arc<Checkout>> {
    let checkout = host.checkout(headers)?;
    if checkout.document != *document || host.role(headers)? != Role::Editor {
        return Err(Error::Forbidden.into());
    }
    Ok(checkout)
}

/// Read a request to test, which can be large. Only as many are read as may
/// wait, and none can keep its place without sending the rest.
async fn receive(host: &Host, request: Request) -> Result<(Start, OwnedSemaphorePermit)> {
    let Ok(place) = host.waiting.clone().try_acquire_owned() else {
        // Browsers report a reply sent before the end of a request as a lost
        // connection. Let the rest go by, and keep none of it.
        let mut rest = request.into_body().into_data_stream();
        let mut left = 2 * MAX_INPUT;
        let pass = async {
            while let Some(Ok(part)) = poll_fn(|cx| Pin::new(&mut rest).poll_next(cx)).await {
                match left.checked_sub(part.len() as u64) {
                    Some(less) => left = less,
                    None => break,
                }
            }
        };
        let _ = tokio::time::timeout(UPLOAD, pass).await;
        return Err(Error::Busy.into());
    };
    let Json(input) = tokio::time::timeout(UPLOAD, Json::from_request(request, &()))
        .await
        .map_err(|_| Error::Unavailable)?
        .map_err(|_| Error::InvalidRequest)?;
    Ok((input, place))
}

async fn start(
    State(host): State<App>,
    headers: HeaderMap,
    request: Request,
) -> Result<Json<serde_json::Value>> {
    let document = host.checkout(&headers)?.document.clone();
    allowed(&host, &headers, &document)?;
    let (input, place) = receive(&host, request).await?;
    // Time has passed, so ask again.
    let checkout = allowed(&host, &headers, &input.document)?;
    let owner = Owner {
        session: host.key(&headers),
        document: input.document.clone(),
    };
    let app = host.clone();
    let active = checkout.clone();
    // Without a channel, only what the client sent is used of a linked one.
    let access = {
        let (host, checkout) = (host.clone(), checkout.clone());
        let channel = input.channel.is_some();
        async move {
            match channel {
                true => github::checkout::still(&host, &headers, &checkout).await,
                false => Ok(()),
            }
        }
    };
    let data = move |stage: &str, chosen: Option<&str>| assigned(&app, &checkout, stage, chosen);
    let channel = move |id: &str| channels::select(&active, id, &read);
    execute(host, owner, input, place, access, data, channel).await
}

/// Data the operator assigned to a source, or its default when none is chosen.
/// The operator assigned that data to the pipelines of this server. A linked
/// repository may hold any pipeline, so the person testing supplies every file.
fn assigned(
    host: &Host,
    checkout: &Checkout,
    stage: &str,
    chosen: Option<&str>,
) -> std::result::Result<Option<(String, String)>, Error> {
    let found = host
        .preview_allowed(checkout)
        .then(|| host.locations.debug_inputs(checkout))
        .into_iter()
        .flatten()
        .find(|(id, _, binding)| {
            binding.node == stage && chosen.is_none_or(|wanted| wanted == *id)
        });
    match found {
        Some((id, path, _)) => Ok(Some((
            path.to_owned(),
            host.locations.snapshot(checkout, id)?,
        ))),
        None if chosen.is_some() => Err(Error::Forbidden),
        None => Ok(None),
    }
}

async fn ask(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Ask>,
) -> Result<Json<serde_json::Value>> {
    allowed(&host, &headers, &input.document)?;
    let owner = Owner {
        session: host.key(&headers),
        document: input.document.clone(),
    };
    answer(host, owner, input).await
}

fn demo_owner(document: &DocumentId) -> Result<Owner> {
    if document.workspace.0 != "demo" {
        return Err(Error::Forbidden.into());
    }
    Ok(Owner {
        session: None,
        document: document.clone(),
    })
}

async fn demo_start(State(host): State<App>, request: Request) -> Result<Json<serde_json::Value>> {
    let (input, place) = receive(&host, request).await?;
    let owner = demo_owner(&input.document)?;
    let path = input.document.path.as_str().to_owned();
    let data = move |stage: &str, _: Option<&str>| {
        Ok(demo::data(&path, stage).map(|(name, text)| (name.to_owned(), text.to_owned())))
    };
    let access = async { Ok(()) };
    execute(host, owner, input, place, access, data, |_| {
        Err(Error::Forbidden)
    })
    .await
}

async fn demo_ask(
    State(host): State<App>,
    Json(input): Json<Ask>,
) -> Result<Json<serde_json::Value>> {
    let owner = demo_owner(&input.document)?;
    answer(host, owner, input).await
}

/// A file name as a browser gives it, without a folder.
fn plain(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && name.len() < 256 && !name.contains(['/', '\0'])
}

fn alike(files: &[Upload]) -> bool {
    let names: std::collections::HashSet<_> = files.iter().map(|f| &f.name).collect();
    names.len() < files.len()
}

async fn execute(
    host: App,
    owner: Owner,
    input: Start,
    waiting: OwnedSemaphorePermit,
    access: impl Future<Output = Result<()>>,
    data: impl Fn(&str, Option<&str>) -> std::result::Result<Option<(String, String)>, Error>
    + Send
    + 'static,
    channel: impl Fn(&str) -> std::result::Result<Selection, Error> + Send + 'static,
) -> Result<Json<serde_json::Value>> {
    let sent = input.inputs.values().map(|data| match data {
        Data::Files(files) => files.len(),
        Data::Assigned(_) => 1,
    });
    let sent: usize = sent.sum();
    if input.text.len() > 1024 * 1024
        || input.inputs.len() > MAX_SOURCES
        || sent > MAX_FILES
        || !compile::schemas_fit(&input.schemas)
    {
        return Err(Error::InvalidRequest.into());
    }
    // Runs take far longer than a compile, so they never use its slots.
    let permit = host
        .testers
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| Error::Unavailable)?;
    // It may have waited long, so ask only now.
    access.await?;
    blocking(move || {
        let _permit = (permit, waiting);
        let mut files = BTreeMap::new();
        let mut used = vec![];
        let mut run = Run {
            text: input.text,
            inputs: BTreeMap::new(),
            schemas: input.schemas,
            channel: input.channel.as_deref().map(&channel).transpose()?,
        };
        if let Some(draft) = input.channel_text {
            let redrafted = run.channel.as_mut().and_then(|one| one.redraft(draft));
            redrafted.ok_or(Error::InvalidRequest)?;
        }
        for (stage, chosen) in input.inputs {
            match chosen {
                Data::Files(files) => {
                    let fits = |f: &Upload| plain(&f.name) && f.bytes().is_some();
                    if !files.iter().all(fits) || alike(&files) {
                        return Err(Error::InvalidRequest);
                    }
                    used.push((stage.clone(), json!({"kind": "yours"})));
                    run.inputs.insert(stage, files);
                }
                Data::Assigned(id) => {
                    files.insert(stage, Some(id));
                }
            }
        }
        // The worker names a source that has no data. Supply its default and
        // try again, so only the engine ever decides what a source is.
        loop {
            for (stage, id) in std::mem::take(&mut files) {
                let Some((name, text)) = data(&stage, id.as_deref())? else {
                    return Ok(json!({"refused": {"missing_input": stage}}));
                };
                used.push((stage.clone(), json!({"kind": "assigned", "name": name})));
                let name = name.rsplit('/').next().unwrap_or_default().to_owned();
                let file = Upload {
                    name,
                    modified: None,
                    text,
                    latin1: false,
                };
                run.inputs.insert(stage, vec![file]);
            }
            let given = run.inputs.values().flatten();
            if given.map(|f| f.text.len() as u64).sum::<u64>() > MAX_INPUT {
                return Ok(json!({"refused": "too_large"}));
            }
            match compile::run_trial(&run).map_err(|_| Error::Unavailable)? {
                Err(Refusal::MissingInput(stage)) if !run.inputs.contains_key(&stage) => {
                    files.insert(stage, None);
                }
                Err(refusal) => return Ok(json!({"refused": refusal})),
                Ok((mut report, records)) => {
                    let mut inputs = vec![];
                    for read in std::mem::take(&mut report.inputs) {
                        let of = used.iter().find(|(stage, _)| *stage == read.stage);
                        let mut input = of.map_or_else(|| json!({}), |(_, of)| of.clone());
                        input["stage"] = json!(read.stage);
                        input["files"] = json!(read.files);
                        input["left_out"] = json!(read.left_out);
                        input["guessed"] = json!(read.guessed);
                        input["by_start"] = json!(read.by_start);
                        input["tied"] = json!(read.tied);
                        inputs.push(input);
                    }
                    let capture = match Capture::new(report, &records) {
                        Ok(capture) => capture,
                        Err(Problem::TooLarge) => return Ok(json!({"refused": "limit"})),
                        Err(Problem::Unreadable) => return Err(Error::Unavailable),
                    };
                    let session = owner.session;
                    // It may have ended while the test ran.
                    let ended = || {
                        let Some(key) = session else { return Ok(false) };
                        let open = host.sessions.lock().map_err(|_| Error::Unavailable)?;
                        Ok::<_, Error>(!open.contains_key(&key))
                    };
                    if let Some(stage) = &input.sample {
                        if ended()? {
                            return Err(Error::Unauthenticated);
                        }
                        return Ok(match capture.withheld() {
                            Some(why) => json!({"refused": {"together": why}}),
                            None => {
                                json!({"sample": capture.sample(stage).ok_or(Error::InvalidRequest)?})
                            }
                        });
                    }
                    let mut result = match capture.withheld() {
                        // Stages cannot be described, but the errors can.
                        Some(why) => json!({"refused": {"together": why}}),
                        None => capture.summary(&[]).ok_or(Error::Unavailable)?,
                    };
                    let id = host.trials.keep(owner, capture).map_err(|f| f.0)?;
                    if ended()? {
                        session.inspect(|key| host.trials.end(*key));
                        return Err(Error::Unauthenticated);
                    }
                    result["trial"] = json!(id);
                    result["inputs"] = json!(inputs);
                    result["lifetime_seconds"] = json!(LIFETIME.as_secs());
                    return Ok(result);
                }
            }
        }
    })
    .await
}

async fn answer(host: App, owner: Owner, input: Ask) -> Result<Json<serde_json::Value>> {
    if input.only.len() > 16 {
        return Err(Error::InvalidRequest.into());
    }
    if matches!(&input.ask, Question::Named { records, .. } if records.len() > 16) {
        return Err(Error::InvalidRequest.into());
    }
    if matches!(&input.ask, Question::Keyed { by, .. } if by.len() > MAX_KEYS) {
        return Err(Error::InvalidRequest.into());
    }
    let capture = host.trials.get(&owner, &input.trial)?;
    let earlier = match &input.ask {
        Question::Since(id) => Some(host.trials.get(&owner, id)?),
        _ => None,
    };
    let permit = host
        .searches
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| Error::Unavailable)?;
    blocking(move || {
        let _permit = permit;
        let only = &input.only;
        let capture = capture.inside(&input.within).ok_or(Error::InvalidRequest)?;
        match input.ask {
            Question::Stages => capture.summary(only),
            Question::Follow => capture.follow(only),
            Question::Rows {
                stage,
                sort,
                offset,
                limit,
            } => capture.rows(&stage, only, sort.as_ref(), offset, limit),
            Question::Named { stage, records } => capture.named(&stage, &records, only),
            Question::Groups { stage, field } => capture.groups(&stage, field.as_deref(), only),
            Question::Columns { stage } => capture.columns(&stage, only),
            Question::Record { stage, id } => capture.record(&stage, id),
            Question::Errors {
                kind,
                offset,
                limit,
            } => capture.errors(kind, offset, limit),
            Question::Correlation(wanted) => capture.correlated(&wanted),
            Question::Keyed { stage, by } => capture.keyed(&stage, &by),
            Question::Since(_) => earlier.map(|e| match e.inside(&input.within) {
                Some(e) => e.compare(capture),
                // The call is new, so there is nothing to compare.
                None => json!([]),
            }),
        }
        .ok_or(Error::InvalidRequest)
    })
    .await
}
