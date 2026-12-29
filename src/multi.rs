//! Independent access sessions publish authenticated discovery results to one local bridge.
use crate::{
    access::AccessSession,
    agents,
    bridge::{Bridge, BridgeState},
    config::{Backend, Config, Protocol, SearchProvider},
};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{sleep, sleep_until, Instant},
};

#[derive(Clone)]
struct Listing {
    state: Arc<BridgeState>,
    // Entries retain upstream order for default selection.
    entries: Vec<Value>,
}

#[derive(Clone, Default)]
struct Snapshot {
    listings: BTreeMap<String, Listing>,
    attempted: BTreeSet<String>,
}

#[derive(Clone)]
pub struct Directory(watch::Receiver<Snapshot>);

fn prefix(name: &str) -> String {
    format!("wmlm:{}/", name.replace('%', "%25").replace('/', "%2F"))
}

impl Directory {
    pub fn entries(&self) -> Vec<Value> {
        self.0
            .borrow()
            .listings
            .iter()
            .flat_map(|(name, listing)| {
                let prefix = prefix(name);
                listing.entries.iter().cloned().map(move |mut entry| {
                    entry["id"] = format!("{prefix}{}", entry["id"].as_str().unwrap()).into();
                    entry
                })
            })
            .collect()
    }

    pub fn resolve(&self, id: &str) -> Option<(Arc<BridgeState>, String)> {
        let (name, raw) = id.strip_prefix("wmlm:")?.split_once('/')?;
        let snapshot = self.0.borrow();
        let name = name.replace("%2F", "/").replace("%25", "%");
        if !id.starts_with(&prefix(&name)) {
            return None;
        }
        let listing = snapshot.listings.get(&name)?;
        listing
            .entries
            .iter()
            .any(|entry| entry["id"] == raw)
            .then(|| (listing.state.clone(), raw.to_owned()))
    }
}

fn preferred(
    config: &Config,
    agent: &str,
    backend: Option<&str>,
    model: Option<&str>,
    snapshot: &Snapshot,
) -> Option<String> {
    let binding = config.agents.get(agent);
    let wanted = backend.or_else(|| binding.map(|b| b.backend.as_str()));
    let (name, listing) = wanted
        .and_then(|name| snapshot.listings.get_key_value(name))
        .or_else(|| {
            let binding = binding?;
            snapshot.listings.get_key_value(&binding.backend)
        })
        .or_else(|| {
            let id = model.filter(|_| wanted.is_none())?;
            snapshot
                .listings
                .iter()
                .find(|(_, l)| l.entries.iter().any(|v| v["id"] == id))
        })
        .or_else(|| snapshot.listings.first_key_value())?;
    let bound = binding
        .filter(|b| b.backend == *name)
        .and_then(|b| b.model.as_deref());
    let requested = model.filter(|_| wanted.is_none_or(|n| n == name));
    let raw = [requested, bound, config.backends[name].model.as_deref()]
        .into_iter()
        .flatten()
        .find(|id| listing.entries.iter().any(|v| v["id"] == *id))
        .unwrap_or_else(|| listing.entries[0]["id"].as_str().unwrap());
    Some(format!("{}{raw}", prefix(name)))
}

struct Probe {
    name: String,
    backend: Backend,
    state: Arc<BridgeState>,
    updates: watch::Sender<Snapshot>,
    manual_models: Vec<String>,
    refresh: Duration,
    timeout: Duration,
}

impl Probe {
    async fn monitor(&self, access: &mut AccessSession) -> Result<()> {
        access.start(&self.backend.url).await?;
        let health = self
            .backend
            .access
            .as_ref()
            .map(|a| a.health_check_interval_secs)
            .filter(|&n| n > 0)
            .map(Duration::from_secs);
        let polling = async {
            let mut next_refresh = Instant::now();
            let mut last_warning = None;
            loop {
                let mut probe = self.state.discover(self.timeout).await?;
                for model in &self.manual_models {
                    probe.include(model);
                }
                if probe.warning != last_warning {
                    if let Some(reason) = &probe.warning {
                        let hint = if probe.entries.is_empty() {
                            "Set a model ID with --backend NAME --model MODEL or in wmlm cfg."
                        } else {
                            "Using configured models. Inference is unverified."
                        };
                        eprintln!("wmlm: backend {:?}: {reason}. {hint}", self.name);
                    }
                    last_warning = probe.warning;
                    next_refresh = Instant::now();
                }
                let entries = probe.entries;
                if entries.is_empty() {
                    // The API responded. Retry discovery without cycling a working tunnel.
                    self.withdraw();
                    next_refresh = Instant::now() + Duration::from_secs(2);
                } else if Instant::now() >= next_refresh {
                    next_refresh = Instant::now() + self.refresh;
                    let mut restored = false;
                    self.updates.send_if_modified(|s| {
                        if s.listings
                            .get(&self.name)
                            .is_some_and(|l| l.entries == entries)
                        {
                            return false;
                        }
                        restored = !s.attempted.insert(self.name.clone())
                            && !s.listings.contains_key(&self.name);
                        s.listings.insert(
                            self.name.clone(),
                            Listing {
                                state: self.state.clone(),
                                entries,
                            },
                        );
                        true
                    });
                    if restored {
                        eprintln!("wmlm: backend {:?} access restored", self.name);
                    }
                }
                let next = health.map_or(next_refresh, |interval| {
                    (Instant::now() + interval).min(next_refresh)
                });
                tokio::select! {
                    _ = sleep_until(next) => (),
                    _ = self.state.probe_requested.notified() => next_refresh = Instant::now(),
                }
            }
        };
        tokio::select! {
            result = polling => result,
            exit = access.wait_for_exit() => { exit?; bail!("access command exited") }
        }
    }

    fn withdraw(&self) -> bool {
        self.updates.send_if_modified(|s| {
            let first = s.attempted.insert(self.name.clone());
            s.listings.remove(&self.name).is_some() || first
        })
    }

    async fn run(self, mut stop: watch::Receiver<bool>) {
        let mut access = AccessSession::new(self.backend.access.clone()).with_output_to_stderr();
        loop {
            let result = tokio::select! {
                result = self.monitor(&mut access) => result,
                _ = stop.changed() => break,
            };
            if self.withdraw() {
                if let Err(error) = result {
                    eprintln!("wmlm: backend {:?}: {error:#}; retrying", self.name);
                }
            }
            access.cleanup().await;
            tokio::select! { _ = sleep(Duration::from_secs(2)) => (), _ = stop.changed() => break }
        }
        access.cleanup().await;
    }
}

pub async fn launch(cli: &crate::Cli, config: Config, agent: &str, args: &[String]) -> Result<u8> {
    // Use compatible session-wide options even if the user later changes protocol.
    let native = agents::protocol(agent)?;
    let protocol = if config.backends.values().all(|b| b.protocol == native) {
        native
    } else {
        Protocol::ChatCompletions
    };
    if cli.show_arguments {
        let arguments = agents::automatic_arguments(
            agent,
            "<bridge-url>/v1",
            Some("<discovered-model>"),
            protocol,
            (agent == "codex").then_some("<temporary-catalog>"),
        );
        println!("{}", serde_json::to_string(&arguments)?);
        return Ok(0);
    }
    anyhow::ensure!(
        !config.backends.is_empty(),
        "no registered backends; run wmlm cfg"
    );
    let mut signals = crate::agent_process::ShutdownSignals::install()?;
    let (updates, catalog) = watch::channel(Snapshot::default());
    let mut directory = Directory(catalog);
    let bridge = Bridge::start_all(directory.clone()).await?;
    let (shutdown, stop) = watch::channel(false);
    let mut workers = JoinSet::new();
    let used = Arc::new(Mutex::new(BTreeSet::new()));
    let start = Instant::now();
    let soft = start + Duration::from_secs(config.model_probe_soft_timeout_secs.into());
    let hard = start + Duration::from_secs(config.model_probe_hard_timeout_secs.into());
    let binding = config.agents.get(agent);
    let target = cli
        .backend
        .as_deref()
        .or_else(|| binding.map(|b| b.backend.as_str()));
    let requested = cli
        .model
        .as_deref()
        .or_else(|| {
            binding
                .filter(|b| Some(b.backend.as_str()) == target)
                .and_then(|b| b.model.as_deref())
        })
        .or_else(|| {
            target
                .and_then(|n| config.backends.get(n))?
                .model
                .as_deref()
        });
    for (name, backend) in &config.backends {
        // Never attach an unscoped model preference to unrelated backends.
        let manual_models = [
            backend.model.as_ref(),
            binding
                .filter(|b| b.backend == *name)
                .and_then(|b| b.model.as_ref()),
            cli.model.as_ref().filter(|_| {
                target == Some(name.as_str()) || (target.is_none() && config.backends.len() == 1)
            }),
        ]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
        let target = backend.clone();
        let name = name.clone();
        let search = config.web_search.clone();
        let candidates = config.random_port_candidates.clone();
        let used = used.clone();
        let updates = updates.clone();
        let mut stop = stop.clone();
        let refresh = Duration::from_secs(config.model_catalog_refresh_interval_secs.into());
        let timeout = Duration::from_secs(config.model_probe_hard_timeout_secs.into());
        workers.spawn(async move {
            loop {
                match prepare_target(&target, &search, &candidates, &used) {
                    Ok((backend, state)) => {
                        Probe {
                            name,
                            backend,
                            state,
                            updates,
                            manual_models,
                            refresh,
                            timeout,
                        }
                        .run(stop)
                        .await;
                        return;
                    }
                    Err(err) => {
                        if updates.send_if_modified(|s| s.attempted.insert(name.clone())) {
                            eprintln!("wmlm: backend {name:?}: {err:#}; retrying");
                        }
                        tokio::select! {
                            _ = stop.changed() => return,
                            _ = sleep(Duration::from_secs(2)) => (),
                        }
                    }
                }
            }
        });
    }
    let run = async {
        let selected = loop {
            let now = Instant::now();
            {
                let snapshot = directory.0.borrow_and_update();
                if now >= soft || snapshot.attempted.len() == config.backends.len() {
                    if let Some(id) = preferred(
                        &config,
                        agent,
                        cli.backend.as_deref(),
                        cli.model.as_deref(),
                        &snapshot,
                    ) {
                        break id;
                    }
                }
            }
            if now >= hard {
                bail!(
                    "no models discovered within the {}s model probe hard timeout",
                    config.model_probe_hard_timeout_secs
                );
            }
            tokio::select! {
                _ = sleep_until(if now < soft {soft} else {hard}) => (),
                result = directory.0.changed() => result?,
                signal = signals.recv() => return Ok(128 + signal as u8),
            }
        };
        let mut ids = vec![selected.clone()];
        for entry in directory.entries() {
            let id = entry["id"].as_str().unwrap();
            if id != selected {
                ids.push(id.to_owned());
            }
        }
        if target.is_some_and(|n| !selected.starts_with(&prefix(n)))
            || requested.is_some_and(|m| selected.split_once('/').map(|(_, id)| id) != Some(m))
        {
            let preference = match (target, requested) {
                (Some(name), Some(id)) => format!("model {}{id}", prefix(name)),
                (Some(name), None) => format!("backend {name:?}"),
                (_, Some(id)) => format!("model {id:?}"),
                _ => unreachable!("a preference was unavailable"),
            };
            eprintln!("wmlm: preferred {preference} unavailable; starting with {selected}");
        } else {
            eprintln!("wmlm: starting with {selected}");
        }
        let mut launch = agents::prepare_with_arguments(
            agent,
            &bridge.base_url,
            &bridge.token,
            None,
            args,
            protocol,
            &ids,
            !cli.no_auto_args,
            true,
        )?;
        let mut child = crate::agent_process::AgentProcess::spawn(launch.take_command())
            .with_context(|| format!("could not launch {agent}"))?;
        let running = child.run(agent, &mut signals);
        tokio::pin!(running);
        loop {
            tokio::select! {
                result = &mut running => return Ok(result?),
                result = directory.0.changed() => {
                    result?;
                    if let Err(err) = launch.update_catalog(&directory.entries()) {
                        eprintln!("wmlm: could not update {agent} model selector: {err:#}");
                    }
                }
            }
        }
    };
    let result = run.await;
    drop(shutdown);
    while let Some(result) = workers.join_next().await {
        if let Err(err) = result {
            eprintln!("wmlm: backend worker stopped: {err}");
        }
    }
    result
}

fn prepare_target(
    template: &Backend,
    search: &SearchProvider,
    candidates: &str,
    used: &Mutex<BTreeSet<u16>>,
) -> Result<(Backend, Arc<BridgeState>)> {
    let prepare = |backend: Backend, search| -> Result<_> {
        let state = BridgeState::new(backend.clone(), None, search)?;
        Ok((backend, state))
    };
    if !template.uses_random_port() && !search.uses_random_port() {
        return prepare(template.clone(), search.clone());
    }
    let mut used = used
        .lock()
        .map_err(|_| anyhow::anyhow!("port selection interrupted"))?;
    let port = crate::random_port::choose_excluding(candidates, &used)?;
    let target = prepare(template.with_port(port), search.with_port(port))?;
    used.insert(port);
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_successful_target_preparation_reserves_the_port() {
        let backend: Backend = serde_json::from_value(json!({
            "url": "http://localhost:{PORT}", "protocol": "responses"
        }))
        .unwrap();
        let port = crate::random_port::choose(crate::random_port::DEFAULT_CANDIDATES).unwrap();
        let candidates = port.to_string();
        let used = Mutex::new(BTreeSet::new());
        let invalid_search = SearchProvider::Searxng { url: String::new() };

        assert!(prepare_target(&backend, &invalid_search, &candidates, &used).is_err());
        let (target, _) = prepare_target(&backend, &SearchProvider::Public, &candidates, &used)
            .expect("failed preparation must leave the only candidate available");
        assert_eq!(target.url, format!("http://localhost:{port}"));
        assert!(prepare_target(&backend, &SearchProvider::Public, &candidates, &used).is_err());
    }

    #[test]
    fn initial_preferences_respect_backend_scope_and_advertised_order() {
        let backend = json!({"url":"http://localhost","model":"default","protocol":"responses"});
        let config: Config = serde_json::from_value(json!({
            "backends":{"alpha":backend,"beta":backend},
            "agents":{"pi":{"backend":"beta","model":"bound"}}
        }))
        .unwrap();
        let mut snapshot = Snapshot::default();
        for (name, backend) in &config.backends {
            let ids = if name == "beta" {
                vec!["first", "default", "bound", "manual"]
            } else {
                vec!["alpha-first", "second"]
            };
            snapshot.listings.insert(
                name.clone(),
                Listing {
                    state: BridgeState::new(backend.clone(), None, SearchProvider::default())
                        .unwrap(),
                    entries: ids.iter().map(|id| json!({"id":id})).collect(),
                },
            );
        }
        for (agent, backend, model, expected) in [
            ("pi", None, None, "wmlm:beta/bound"),
            ("pi", None, Some("manual"), "wmlm:beta/manual"),
            (
                "pi",
                Some("alpha"),
                Some("manual"),
                "wmlm:alpha/alpha-first",
            ),
            ("pi", Some("missing"), None, "wmlm:beta/bound"),
            ("codex", Some("beta"), None, "wmlm:beta/default"),
            ("codex", None, Some("manual"), "wmlm:beta/manual"),
            ("codex", None, None, "wmlm:alpha/alpha-first"),
        ] {
            assert_eq!(
                preferred(&config, agent, backend, model, &snapshot).as_deref(),
                Some(expected)
            );
        }
    }
}
