use crate::bridge::ModelProbe;
use crate::config::{
    config_path, Access, AgentBinding, Auth, Backend, Config, Protocol, SearchProvider,
};
use crate::connection_test::test_connection;
use anyhow::Result;
use dialoguer::console::{measure_text_width, Key, Term};
use dialoguer::theme::Theme;
use dialoguer::{theme::ColorfulTheme, Confirm, Input, Password, Select};

pub async fn run(alternate_path: Option<&std::path::Path>) -> Result<()> {
    let path = match alternate_path {
        Some(path) => path.to_owned(),
        None => config_path()?,
    };
    let mut config = Config::load_from(&path)?;
    let theme = ColorfulTheme::default();
    println!("\n  wmlm · backend configuration\n");
    println!("Credentials: {} (permissions: 0600)", path.display());
    println!("Changes are saved after each completed action.\n");
    loop {
        let summary = format!(
            "{} backends · {} agent bindings",
            config.backends.len(),
            config.agents.len()
        );
        let choice = Select::with_theme(&theme)
            .with_prompt(summary)
            .items(&[
                "Add backend",
                "Edit backend",
                "Delete backend",
                "Bind agent",
                "Configure web search",
                "Random port candidates",
                "View configuration",
                "Model discovery timing",
                "Exit",
            ])
            .default(0)
            .interact_opt()?;
        let mut updated = config.clone();
        match choice {
            Some(0) | Some(1) => {
                let current = if choice == Some(1) {
                    let Some(name) = select_backend(&config)? else {
                        continue;
                    };
                    Some(name)
                } else {
                    None
                };
                let name = backend_name(&config, current.as_deref())?;
                let existing = current.as_ref().and_then(|old| config.backends.get(old));
                let backend = edit_backend(existing, &config.random_port_candidates).await?;
                if let Some(old) = current.filter(|old| *old != name) {
                    updated.backends.remove(&old);
                    for binding in updated.agents.values_mut().filter(|b| b.backend == old) {
                        binding.backend.clone_from(&name);
                    }
                }
                updated.backends.insert(name, backend);
            }
            Some(2) => {
                let Some(name) = select_backend(&config)? else {
                    continue;
                };
                let bindings = config
                    .agents
                    .iter()
                    .filter(|(_, b)| b.backend == name)
                    .map(|(a, _)| a.as_str())
                    .collect::<Vec<_>>();
                let prompt = if bindings.is_empty() {
                    format!("Delete backend {name}?")
                } else {
                    format!(
                        "Delete {name} and remove bindings for {}?",
                        bindings.join(", ")
                    )
                };
                if !Confirm::with_theme(&theme)
                    .with_prompt(prompt)
                    .default(false)
                    .interact()?
                {
                    continue;
                }
                updated.backends.remove(&name);
                updated.agents.retain(|_, binding| binding.backend != name);
            }
            Some(3) => {
                let agents = ["pi", "opencode", "codex", "claude"];
                let Some(index) = Select::with_theme(&theme)
                    .with_prompt("Agent")
                    .items(&agents)
                    .default(0)
                    .interact_opt()?
                else {
                    continue;
                };
                let Some(backend) = select_backend(&config)? else {
                    continue;
                };
                let existing = config
                    .agents
                    .get(agents[index])
                    .and_then(|b| b.model.as_deref());
                let model = optional_input(
                    "Model override (empty: use backend default / discover models)",
                    existing,
                )?;
                updated
                    .agents
                    .insert(agents[index].to_string(), AgentBinding { backend, model });
            }
            Some(4) => {
                updated.web_search = edit_search(&config.web_search)?;
            }
            Some(5) => {
                updated.random_port_candidates = Input::<String>::with_theme(&theme)
                    .with_prompt("Random port candidates (ports, ranges, comma-separated)")
                    .with_initial_text(&config.random_port_candidates)
                    .validate_with(|value: &String| {
                        crate::random_port::parse_candidates(value)
                            .map(|_| ())
                            .map_err(|e| e.to_string())
                    })
                    .interact_text()?;
            }
            Some(6) => {
                show(&config);
                continue;
            }
            Some(7) => {
                let timing = |prompt, current| {
                    Input::<u32>::with_theme(&theme)
                        .with_prompt(prompt)
                        .default(current)
                        .interact_text()
                };
                updated.model_probe_soft_timeout_secs = timing(
                    "Model probe soft timeout (seconds)",
                    config.model_probe_soft_timeout_secs,
                )?;
                updated.model_probe_hard_timeout_secs = timing(
                    "Model probe hard timeout (seconds)",
                    config.model_probe_hard_timeout_secs,
                )?;
                updated.model_catalog_refresh_interval_secs = timing(
                    "Catalog refresh interval (seconds)",
                    config.model_catalog_refresh_interval_secs,
                )?;
            }
            _ => return Ok(()),
        }
        let saved = match alternate_path {
            Some(_) => updated.save_at(&path),
            None => updated.save(),
        };
        match saved {
            Ok(()) => {
                config = updated;
                println!("Saved to {}\n", path.display());
            }
            Err(error) => eprintln!("Changes were not saved: {error:#}"),
        }
    }
}

fn backend_name(config: &Config, current: Option<&str>) -> Result<String> {
    let theme = ColorfulTheme::default();
    let mut input = Input::<String>::with_theme(&theme).with_prompt("Backend name");
    if let Some(name) = current {
        input = input.default(name.to_owned());
    }
    let name = input
        .validate_with(|value: &String| {
            let name = value.trim();
            if name.is_empty() {
                Err("Enter a backend name")
            } else if Some(name) != current && config.backends.contains_key(name) {
                Err("That backend already exists")
            } else {
                Ok(())
            }
        })
        .interact_text()?;
    Ok(name.trim().to_owned())
}

fn select_backend(config: &Config) -> Result<Option<String>> {
    if config.backends.is_empty() {
        println!("Add a backend first.\n");
        return Ok(None);
    }
    let names: Vec<_> = config.backends.keys().cloned().collect();
    Ok(Select::with_theme(&ColorfulTheme::default())
        .with_prompt("Backend")
        .items(&names)
        .default(0)
        .interact_opt()?
        .map(|i| names[i].clone()))
}

fn optional_input(prompt: &str, existing: Option<&str>) -> Result<Option<String>> {
    let value: String = Input::with_theme(&ColorfulTheme::default())
        .with_prompt(prompt)
        .with_initial_text(existing.unwrap_or(""))
        .allow_empty(true)
        .interact_text()?;
    Ok((!value.trim().is_empty()).then(|| value.trim().to_string()))
}

async fn edit_backend(existing: Option<&Backend>, candidates: &str) -> Result<Backend> {
    let theme = ColorfulTheme::default();
    println!("Use {{PORT}} (any letter case, e.g. {{port}}) in URLs, API keys, and commands for the session's random port.");
    let url: String = Input::with_theme(&theme)
        .with_prompt("Backend base URL (include /v1 if required)")
        .with_initial_text(
            existing
                .map(|b| b.url.as_str())
                .unwrap_or("http://127.0.0.1:8000/v1"),
        )
        .validate_with(|value: &String| -> std::result::Result<(), &str> {
            match reqwest::Url::parse(&crate::random_port::substitute(value, 1024)) {
                Ok(u)
                    if matches!(u.scheme(), "http" | "https")
                        && u.host_str().is_some()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none() =>
                {
                    Ok(())
                }
                _ => Err(
                    "Enter an HTTP(S) base URL without credentials, query parameters, or fragments",
                ),
            }
        })
        .interact_text()?;
    let protocols = [
        Protocol::ChatCompletions,
        Protocol::Responses,
        Protocol::Anthropic,
    ];
    let default = existing
        .and_then(|b| protocols.iter().position(|p| *p == b.protocol))
        .unwrap_or(0);
    let protocol = protocols[Select::with_theme(&theme)
        .with_prompt("Backend API protocol")
        .items(&[
            "OpenAI Chat Completions",
            "OpenAI Responses",
            "Anthropic Messages",
        ])
        .default(default)
        .interact()?];
    let model = optional_input(
        "Default model (empty: discover models)",
        existing.and_then(|b| b.model.as_deref()),
    )?;
    let auth = edit_auth(existing.and_then(|b| b.auth.as_ref()))?;
    let default = usize::from(existing.is_some_and(|b| b.access.is_some()));
    let access = match Select::with_theme(&theme)
        .with_prompt("Backend access")
        .items(&["Direct", "Command"])
        .default(default)
        .interact()?
    {
        0 => None,
        _ => {
            let old = existing.and_then(|b| b.access.as_ref());
            println!("Commands run via /bin/sh -c without interactive input.");
            println!(
                "{{PORT}} (case-insensitive) uses the same random port as the URL and credentials."
            );
            let command = Input::<String>::with_theme(&theme)
                .with_prompt("Access command")
                .with_initial_text(old.map(|a| a.command.as_str()).unwrap_or(""))
                .validate_with(|s: &String| {
                    if s.trim().is_empty() {
                        Err("Command cannot be empty")
                    } else {
                        Ok(())
                    }
                })
                .interact_text()?;
            let persistent = Select::with_theme(&theme)
                .with_prompt("Command lifecycle")
                .items(&[
                    "Finish before launching the agent",
                    "Stay running during the agent session",
                ])
                .default(usize::from(old.is_some_and(|a| a.persistent)))
                .interact()?
                == 1;
            let timeout_secs = Input::<u64>::with_theme(&theme)
                .with_prompt("Readiness timeout in seconds")
                .default(old.map(|a| a.timeout_secs).unwrap_or(30))
                .validate_with(|n: &u64| {
                    if *n > 0 {
                        Ok(())
                    } else {
                        Err("Timeout must be positive")
                    }
                })
                .interact_text()?;
            let health_check_interval_secs = Input::<u64>::with_theme(&theme)
                .with_prompt("API health check interval in seconds (0 disables)")
                .default(old.map(|a| a.health_check_interval_secs).unwrap_or(30))
                .interact_text()?;
            let cleanup = optional_input(
                "Cleanup command (optional)",
                old.and_then(|a| a.cleanup.as_deref()),
            )?;
            Some(Access {
                command,
                persistent,
                cleanup,
                timeout_secs,
                health_check_interval_secs,
            })
        }
    };
    let mut backend = Backend {
        url,
        protocol,
        model,
        auth,
        access,
    };
    if Confirm::with_theme(&theme)
        .with_prompt("Do you want to test the connection?")
        .default(true)
        .interact()?
    {
        println!("Testing connection and model discovery...");
        match test_connection(&backend, candidates).await {
            Ok(ModelProbe {
                warning: Some(warning),
                ..
            }) => {
                println!("Backend reachable. Model discovery failed: {warning}");
                if backend.model.is_none() {
                    backend.model = optional_input("Model ID (empty: save without a model)", None)?;
                }
                if let Some(model) = &backend.model {
                    println!("Using configured model {model:?}. Inference is unverified.");
                } else {
                    println!("Set a model ID to use this backend while discovery is unavailable.");
                }
            }
            Ok(probe) => {
                let models = probe.ids();
                println!("Connection successful. Available models:");
                for model in &models {
                    println!("  {model}");
                }
                if let Some(model) = &backend.model {
                    if !models.contains(model) {
                        println!("Warning: configured model {model:?} is not in the backend's model list.");
                    }
                }
            }
            Err(error) => {
                eprintln!("Connection test failed: {error:#}");
                println!("Settings will still be saved. You can edit the backend to correct them.");
            }
        }
        println!();
    }
    Ok(backend)
}

fn masked_key(value: &str) -> String {
    let hidden = value.chars().count().saturating_sub(3);
    "*".repeat(hidden) + &value.chars().skip(hidden).collect::<String>()
}

fn input_api_key(prompt: &str, allow_empty: bool) -> Result<String> {
    let term = Term::stderr();
    anyhow::ensure!(term.is_term(), "not a terminal");
    term.write_line("Use {PORT} (any letter case, e.g. {port}) for the session's random port.")?;
    let mut prefix = String::new();
    ColorfulTheme::default().format_password_prompt(&mut prefix, prompt)?;
    let mut value = String::new();
    let mut wrapped_lines = 0;
    loop {
        term.clear_line()?;
        term.clear_last_lines(wrapped_lines)?;
        let display = format!("{prefix}{}", masked_key(&value));
        term.write_str(&display)?;
        term.flush()?;
        let width = usize::from(term.size().1).max(1);
        wrapped_lines = measure_text_width(&display).saturating_sub(1) / width;
        match term.read_key()? {
            Key::Enter if allow_empty || !value.is_empty() => {
                term.write_line("")?;
                return Ok(value);
            }
            Key::Backspace => {
                value.pop();
            }
            Key::Char(c) if !c.is_control() => value.push(c),
            Key::Escape | Key::CtrlC => {
                term.write_line("")?;
                anyhow::bail!("API key entry cancelled");
            }
            _ => {}
        }
    }
}

fn edit_auth(existing: Option<&Auth>) -> Result<Option<Auth>> {
    let theme = ColorfulTheme::default();
    if existing.is_some()
        && Confirm::with_theme(&theme)
            .with_prompt("Keep existing authentication credentials?")
            .default(true)
            .interact()?
    {
        return Ok(existing.cloned());
    }
    Ok(
        match Select::with_theme(&theme)
            .with_prompt("Authentication")
            .items(&["None", "Bearer token", "HTTP Basic"])
            .default(0)
            .interact()?
        {
            1 => Some(Auth::Bearer {
                token: input_api_key("Bearer token", false)?,
            }),
            2 => {
                let username = Input::<String>::with_theme(&theme)
                    .with_prompt("Username")
                    .validate_with(|s: &String| {
                        if s.contains(':') {
                            Err("Username cannot contain ':'")
                        } else {
                            Ok(())
                        }
                    })
                    .interact_text()?;
                let password = Password::with_theme(&theme)
                    .with_prompt("Password")
                    .allow_empty_password(true)
                    .interact()?;
                Some(Auth::Basic { username, password })
            }
            _ => None,
        },
    )
}

fn edit_search(existing: &SearchProvider) -> Result<SearchProvider> {
    let theme = ColorfulTheme::default();
    let default = match existing {
        SearchProvider::Public => 0,
        SearchProvider::Searxng { .. } => 1,
        SearchProvider::Brave { .. } => 2,
    };
    let Some(choice) = Select::with_theme(&theme)
        .with_prompt("Web search provider")
        .items(&[
            "Public search (DuckDuckGo, no API key)",
            "SearXNG instance",
            "Brave Search API",
        ])
        .default(default)
        .interact_opt()?
    else {
        return Ok(existing.clone());
    };
    let provider = match choice {
        0 => SearchProvider::Public,
        1 => {
            println!("Use {{PORT}} (any letter case, e.g. {{port}}) in the URL for the session's random port.");
            let current = match existing {
                SearchProvider::Searxng { url } => url.as_str(),
                _ => "http://localhost:8080",
            };
            let url: String = Input::with_theme(&theme)
                .with_prompt("SearXNG base URL (JSON output must be enabled)")
                .with_initial_text(current)
                .validate_with(|url: &String| {
                    SearchProvider::Searxng {
                        url: url.trim().to_owned(),
                    }
                    .validate()
                    .map_err(|err| err.to_string())
                })
                .interact_text()?;
            SearchProvider::Searxng {
                url: url.trim().to_owned(),
            }
        }
        _ => {
            let current = match existing {
                SearchProvider::Brave { api_key } => Some(api_key),
                _ => None,
            };
            let key = input_api_key(
                if current.is_some() {
                    "Brave API key (empty: keep existing)"
                } else {
                    "Brave API key"
                },
                current.is_some(),
            )?;
            SearchProvider::Brave {
                api_key: if key.is_empty() {
                    current.unwrap().clone()
                } else {
                    key
                },
            }
        }
    };
    provider.validate()?;
    Ok(provider)
}

fn show(config: &Config) {
    println!(
        "\nRandom port candidates: {}",
        config.random_port_candidates
    );
    println!("\nWeb search: {:?}", config.web_search);
    for (name, backend) in &config.backends {
        let auth = match &backend.auth {
            None => "none",
            Some(Auth::Bearer { .. }) => "bearer (hidden)",
            Some(Auth::Basic { .. }) => "HTTP Basic (hidden)",
        };
        let access = match &backend.access {
            None => "direct",
            Some(a) if a.persistent => "persistent command",
            Some(_) => "preparation command",
        };
        println!(
            "\n{name}: {}\n  {:?} · model: {}\n  authentication: {auth} · access: {access}",
            backend.url,
            backend.protocol,
            backend
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or("discover models")
        );
    }
    for (agent, binding) in &config.agents {
        println!(
            "\n{agent} → {} · model: {}",
            binding.backend,
            binding
                .model
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or("backend default / discovery")
        );
    }
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_preview_shows_only_the_last_three_characters() {
        for (value, expected) in [
            ("", ""),
            ("a", "a"),
            ("ab", "ab"),
            ("abc", "abc"),
            ("abcd", "*bcd"),
            ("secret-key", "*******key"),
            ("é한글abc", "***abc"),
        ] {
            assert_eq!(masked_key(value), expected);
        }
    }
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::get,
        Json, Router,
    };
    use serde_json::json;
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };

    #[tokio::test]
    async fn connection_test_checks_remote_auth_and_cleans_up_on_success_and_failure() {
        for status in [StatusCode::OK, StatusCode::UNAUTHORIZED] {
            let called = Arc::new(AtomicBool::new(false));
            let observed = called.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            let app = Router::new().route(
                "/v1/models",
                get(move |headers: HeaderMap| async move {
                    assert_eq!(headers["authorization"], "Bearer backend-secret");
                    observed.store(true, Ordering::SeqCst);
                    (status, Json(json!({"data":[{"id":"remote/model"}]})))
                }),
            );
            let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let directory = tempfile::tempdir().unwrap();
            let marker = directory.path().join("cleaned");
            let backend = Backend {
                url,
                protocol: Protocol::ChatCompletions,
                model: Some("configured/model".into()),
                auth: Some(Auth::Bearer {
                    token: "backend-secret".into(),
                }),
                access: Some(Access {
                    command: "true".into(),
                    persistent: false,
                    timeout_secs: 2,
                    health_check_interval_secs: 30,
                    cleanup: Some(format!("touch '{}'", marker.display())),
                }),
            };
            // The backend already owns this sole candidate. With no placeholder,
            // connection testing must bypass random-port availability checks.
            let occupied = reqwest::Url::parse(&backend.url)
                .unwrap()
                .port()
                .unwrap()
                .to_string();
            let result = test_connection(&backend, &occupied).await;
            if status.is_success() {
                assert_eq!(result.unwrap().ids(), ["remote/model"]);
            } else {
                assert!(result.unwrap().warning.unwrap().contains("401"));
            }
            assert!(
                called.load(Ordering::SeqCst),
                "explicit models must still contact the backend"
            );
            assert!(
                marker.exists(),
                "cleanup must run even when authentication fails"
            );
            task.abort();
        }
    }
}
