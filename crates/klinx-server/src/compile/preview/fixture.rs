//! Virtual records use logical column names. No production reader runs.
use super::*;
use clinker_plan::config::{PipelineNode, ScopedVarType, SourceSchema};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) type Variables = BTreeMap<String, String>;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub node: String,
    pub fields: Vec<String>,
    pub legacy: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Adapter {
    pub binding: Binding,
    columns: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Fixture {
    pub adapter: Adapter,
    pub csv: String,
    pub additional: Vec<Fixture>,
    pub vars: Variables,
}

pub(crate) fn qualify(
    text: String,
    bindings: Vec<Binding>,
    vars: Variables,
    composed: bool,
) -> Result<Vec<Option<Adapter>>, klinx_api::WorkspaceError> {
    use klinx_api::WorkspaceError;
    let data = super::super::launch(&super::super::Job::Sources(text, bindings, vars, composed))
        .map_err(|_| WorkspaceError::Unavailable)?;
    serde_json::from_slice(&data).map_err(|_| WorkspaceError::Unavailable)
}

#[cfg(test)]
pub(crate) fn adapters(
    text: &str,
    bindings: Vec<Binding>,
    vars: &Variables,
) -> Vec<Option<Adapter>> {
    source_adapters(text, bindings, vars, false)
}

// Only the service can set composed, after the closed draft set has
// passed the same isolated binding compiler as the composition canvas.
pub(crate) fn source_adapters(
    text: &str,
    bindings: Vec<Binding>,
    vars: &Variables,
    composed: bool,
) -> Vec<Option<Adapter>> {
    let config = clinker_plan::config::parse_config_without_env(text)
        .ok()
        .filter(|config| {
            runtime(config, vars).is_ok()
                && if composed {
                    (1..=8).contains(
                        &config
                            .nodes
                            .iter()
                            .filter(|node| matches!(node.value, PipelineNode::Source { .. }))
                            .count(),
                    )
                } else {
                    klinx_core::snapshot::independent(text, config)
                }
        });
    bindings
        .into_iter()
        .map(|mut binding| {
            let config = config.as_ref()?;
            if composed && binding.legacy {
                return None;
            }
            if binding.legacy {
                orders_config(text, config, true).ok()?;
                binding.fields = FIELDS.iter().map(|s| s.to_string()).collect();
            }
            let mut nodes = config
                .nodes
                .iter()
                .filter(|n| n.value.name() == binding.node);
            let PipelineNode::Source { config: body, .. } = &nodes.next()?.value else {
                return None;
            };
            let SourceSchema::Columns(columns) = &body.schema else {
                return None;
            };
            if nodes.next().is_some() || !(1..=128).contains(&columns.len()) {
                return None;
            }
            let columns = columns
                .iter()
                .map(|c| {
                    let ty = serde_json::to_value(&c.ty).ok()?;
                    let ty = ty.as_str()?;
                    if !matches!(
                        ty,
                        "int" | "string" | "float" | "bool" | "decimal" | "date" | "date_time"
                    ) {
                        return None;
                    }
                    Some((c.name.clone(), ty.to_owned()))
                })
                .collect::<Option<Vec<_>>>()?;
            Some(Adapter { binding, columns })
        })
        .collect()
}

fn scalar(kind: &str, text: &str) -> Option<Value> {
    if text.len() > 1024 || text.chars().any(char::is_control) {
        return None;
    }
    Some(match kind {
        "int" => Value::Integer(text.parse().ok()?),
        "float" => Value::Float(text.parse().ok().filter(|v: &f64| v.is_finite())?),
        "bool" => Value::Bool(text.parse().ok()?),
        "decimal" => Value::Decimal(text.parse().ok()?),
        "date" => Value::Date(text.parse().ok()?),
        "date_time" => Value::DateTime(text.parse().ok()?),
        "string" => Value::string_unique(text),
        _ => return None,
    })
}

pub(super) fn runtime(
    config: &PipelineConfig,
    vars: &Variables,
) -> Result<EffectiveRuntimeVariables, Problem> {
    let mut runtime = EffectiveRuntimeVariables::default();
    for (name, text) in vars {
        let decl = config
            .pipeline
            .vars
            .as_ref()
            .and_then(|v| v.get(name))
            .ok_or(Problem::Recapture)?;
        let kind = match decl.var_type {
            ScopedVarType::String => "string",
            ScopedVarType::Float => "float",
            ScopedVarType::Bool => "bool",
            ScopedVarType::Int => "int",
            ScopedVarType::Date => "date",
            ScopedVarType::DateTime => "date_time",
        };
        let value = scalar(kind, text).ok_or(Problem::Recapture)?;
        runtime.static_vars.insert(name.clone(), value);
    }
    Ok(runtime)
}

impl Adapter {
    // Bounded logical CSV fixtures. Refuse quoting rather than split a
    // quoted field into multiple values or silently change its contents.
    fn lines<'a>(&'a self, csv: &'a str) -> Option<impl Iterator<Item = &'a str>> {
        let mut lines = csv.lines();
        if csv.contains('"')
            || lines
                .next()?
                .split(',')
                .ne(self.columns.iter().map(|(name, _)| name.as_str()))
        {
            return None;
        }
        Some(lines)
    }
    pub(crate) fn count(&self, csv: &str) -> Option<usize> {
        if self.binding.legacy {
            return super::count_orders(csv);
        }
        let mut n = 0;
        for line in self.lines(csv)? {
            n += 1;
            if n > 100 {
                return None;
            }
            let mut cells = line.split(',');
            for (_, kind) in &self.columns {
                scalar(kind, cells.next()?)?;
            }
            if cells.next().is_some() {
                return None;
            }
        }
        (n > 0).then_some(n)
    }
}

impl Fixture {
    pub(super) fn rows(&self, selection: &Selection<'_>) -> Result<Vec<Record>, Problem> {
        self.records(|| selection.empty_row())
    }

    pub(super) fn records(
        &self,
        empty: impl Fn() -> Result<Record, Error>,
    ) -> Result<Vec<Record>, Problem> {
        self.adapter.count(&self.csv).ok_or(Problem::Recapture)?;
        self.adapter
            .lines(&self.csv)
            .ok_or(Problem::Recapture)?
            .map(|line| {
                let mut row = empty()?;
                for ((name, kind), cell) in self.adapter.columns.iter().zip(line.split(',')) {
                    row.set(name, scalar(kind, cell).ok_or(Problem::Recapture)?);
                }
                Ok(row)
            })
            .collect()
    }
}

impl Fixture {
    // The source has no executable boundary. Display the typed test input
    // directly, enforcing the same field grant before any data leaves here.
    pub(super) fn sample(
        &self,
        fields: &[&str],
        input: Option<N>,
        origin: Option<&str>,
    ) -> Result<serde_json::Value, Problem> {
        self.adapter.count(&self.csv).ok_or(Problem::Recapture)?;
        let mut events = Vec::new();
        const LIMIT: usize = 256 * 1024;
        let mut remaining = LIMIT;
        let mut coverage = "complete";
        let mut restricted = false;
        for (i, line) in self
            .adapter
            .lines(&self.csv)
            .ok_or(Problem::Recapture)?
            .enumerate()
        {
            let ordinal = (i + 1) as u64;
            if input.is_some_and(|id| id.get() != ordinal) {
                continue;
            }
            let mut cells = Vec::new();
            for ((name, kind), text) in self.adapter.columns.iter().zip(line.split(',')) {
                if !fields.contains(&name.as_str()) {
                    restricted = true;
                    cells.push(json!({"name":name,"status":"redacted"}));
                    continue;
                }
                let value = match scalar(kind, text).ok_or(Problem::Recapture)? {
                    Value::Bool(v) => json!(v),
                    Value::String(_) | Value::DateTime(_) => json!(text),
                    other => json!(other.to_string()),
                };
                let kind = if kind == "date_time" {
                    "datetime"
                } else {
                    kind
                };
                cells.push(json!({"name":name,"kind":kind,"status":"value","value":value}));
            }
            let mut event = json!({"input":ordinal.to_string(),"cells":cells,"outcome":"row"});
            if let Some(source) = origin {
                event["source"] = json!(source);
            }
            // Charge one newline per complete event, as in the worker page.
            let bytes = 1 + serde_json::to_vec(&event)
                .map_err(|_| Problem::Failed)?
                .len();
            if bytes > remaining {
                coverage = "byte_limit";
                break;
            }
            remaining -= bytes;
            events.push(event);
        }
        Ok(
            json!({"display":{"coverage":coverage,"restricted":restricted,"events":events,"display_bytes":LIMIT - remaining}}),
        )
    }
}
