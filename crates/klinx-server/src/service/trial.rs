//! Test runs of an unsaved draft. The records of every stage stay in memory
//! for a short time and are answered a page at a time. Nothing is written to
//! the checkout, and no authored output is produced.
use super::*;
use crate::compile::trial::{MAX_INPUT, Refusal, Report, Request as Run};
use std::collections::BTreeMap;

mod capture;
use capture::{Capture, Clause, Problem, Sort};

const LIFETIME: Duration = Duration::from_secs(30 * 60);
/// Drafts are tested often. Keep a few so a client can compare two of them.
const PER_OWNER: usize = 8;
/// Over all sessions. The oldest run makes room for a new one.
const TOTAL: usize = 64;
const TOTAL_BYTES: usize = 1024 * 1024 * 1024;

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

#[derive(Default)]
pub(super) struct Trials(Mutex<HashMap<String, Held>>);

impl Trials {
    fn keep(&self, owner: Owner, capture: Capture) -> Result<String> {
        let mut held = self.0.lock().map_err(|_| Error::Unavailable)?;
        held.retain(|_, h| h.used.elapsed() < LIFETIME);
        // The public demo has no sessions, and its visitors are told apart only
        // by the random id of their run. They share the overall limits, so a
        // busy demo can let go of a run early. The client then repeats it.
        let mine = |h: &Held| owner.session.is_some() && h.owner == owner;
        let size = capture.size();
        loop {
            let crowded = held.values().filter(|h| mine(h)).count() >= PER_OWNER;
            let used: usize = held.values().map(|h| h.capture.size()).sum();
            if !crowded && held.len() < TOTAL && used + size <= TOTAL_BYTES {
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
        let mut held = self.0.lock().map_err(|_| Error::Unavailable)?;
        held.retain(|_, h| h.used.elapsed() < LIFETIME);
        // One answer for "expired" and "not yours".
        let found = held
            .get_mut(id)
            .filter(|h| h.owner == *owner)
            .ok_or(Error::NotFound)?;
        found.used = Instant::now();
        Ok(found.capture.clone())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    document: DocumentId,
    text: String,
    /// Test data by source stage. A source left out uses its default.
    #[serde(default)]
    inputs: BTreeMap<String, Data>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Data {
    /// Sent by the person testing. Used for this run only.
    Text(String),
    /// A file the operator assigned to this pipeline.
    Assigned(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    document: DocumentId,
    trial: String,
    #[serde(default)]
    only: Vec<Clause>,
    ask: Question,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Question {
    Stages,
    Rows {
        stage: String,
        sort: Option<Sort>,
        #[serde(default)]
        offset: usize,
        limit: usize,
    },
    Groups {
        stage: String,
        /// Absent to let the server choose one that splits the records.
        field: Option<String>,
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

async fn start(
    State(host): State<App>,
    headers: HeaderMap,
    Json(input): Json<Start>,
) -> Result<Json<serde_json::Value>> {
    let checkout = allowed(&host, &headers, &input.document)?;
    let owner = Owner {
        session: host.key(&headers),
        document: input.document.clone(),
    };
    let app = host.clone();
    execute(host, owner, input, move |stage, chosen| {
        assigned(&app, &checkout, stage, chosen)
    })
    .await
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

async fn demo_start(
    State(host): State<App>,
    Json(input): Json<Start>,
) -> Result<Json<serde_json::Value>> {
    let owner = demo_owner(&input.document)?;
    let path = input.document.path.as_str().to_owned();
    execute(host, owner, input, move |stage, _| {
        Ok(demo::data(&path, stage).map(|(name, text)| (name.to_owned(), text.to_owned())))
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

async fn execute(
    host: App,
    owner: Owner,
    input: Start,
    data: impl Fn(&str, Option<&str>) -> std::result::Result<Option<(String, String)>, Error>
    + Send
    + 'static,
) -> Result<Json<serde_json::Value>> {
    if input.text.len() > 1024 * 1024 || input.inputs.len() > 64 {
        return Err(Error::InvalidRequest.into());
    }
    // A waiting run holds its files in memory. Refuse more than a few.
    let waiting = host
        .waiting
        .clone()
        .try_acquire_owned()
        .map_err(|_| Error::Unavailable)?;
    // Runs take far longer than a compile, so they never use its slots.
    let permit = host
        .testers
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| Error::Unavailable)?;
    blocking(move || {
        let _permit = (permit, waiting);
        let mut files = BTreeMap::new();
        let mut used = vec![];
        let mut run = Run {
            text: input.text,
            inputs: BTreeMap::new(),
        };
        for (stage, chosen) in input.inputs {
            match chosen {
                Data::Text(text) => {
                    used.push(json!({"stage": stage, "kind": "yours"}));
                    run.inputs.insert(stage, text);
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
                used.push(json!({"stage": stage, "kind": "assigned", "name": name}));
                run.inputs.insert(stage, text);
            }
            if run.inputs.values().map(|t| t.len() as u64).sum::<u64>() > MAX_INPUT {
                return Ok(json!({"refused": "too_large"}));
            }
            let Ok(bytes) = compile::run_trial(&run) else {
                return Ok(json!({"refused": "limit"}));
            };
            let end = bytes
                .iter()
                .position(|b| *b == b'\n')
                .unwrap_or(bytes.len());
            let report: std::result::Result<Report, Refusal> =
                serde_json::from_slice(&bytes[..end]).map_err(|_| Error::Unavailable)?;
            match report {
                Err(Refusal::MissingInput(stage)) if !run.inputs.contains_key(&stage) => {
                    files.insert(stage, None);
                }
                Err(refusal) => return Ok(json!({"refused": refusal})),
                Ok(report) => {
                    let records = bytes.get(end + 1..).unwrap_or_default();
                    let capture = match Capture::new(report, records) {
                        Ok(capture) => capture,
                        Err(Problem::TooLarge) => return Ok(json!({"refused": "limit"})),
                        Err(Problem::Unreadable) => return Err(Error::Unavailable),
                    };
                    let mut result = match capture.withheld() {
                        // Stages cannot be described, but the errors can.
                        Some(why) => json!({"refused": {"together": why}}),
                        None => capture.summary(&[]).ok_or(Error::Unavailable)?,
                    };
                    let id = host.trials.keep(owner, capture).map_err(|f| f.0)?;
                    result["trial"] = json!(id);
                    result["inputs"] = json!(used);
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
        match input.ask {
            Question::Stages => capture.summary(only),
            Question::Rows {
                stage,
                sort,
                offset,
                limit,
            } => capture.rows(&stage, only, sort.as_ref(), offset, limit),
            Question::Groups { stage, field } => capture.groups(&stage, field.as_deref(), only),
            Question::Record { stage, id } => capture.record(&stage, id),
            Question::Errors {
                kind,
                offset,
                limit,
            } => capture.errors(kind, offset, limit),
            Question::Since(_) => earlier.map(|e| e.compare(&capture)),
        }
        .ok_or(Error::InvalidRequest)
    })
    .await
}
