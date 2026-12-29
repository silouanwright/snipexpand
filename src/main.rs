mod app;
mod config;
mod daemon;
mod date;
mod decoder;
mod expander;
mod fcitx5;
mod groups;
mod injector;
mod ipc;
mod keyboard;
mod packs;
mod permissions;
mod preview;
mod template;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "snipexpand", about = "Wayland-native text expander", version)]
struct Cli {
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create starter configuration without overwriting existing files
    Init,
    /// Add or overwrite an expansion (use \\n for newlines)
    Add {
        /// Human-readable name shown by snippet browsers
        #[arg(long)]
        label: Option<String>,
        /// Additional search term (repeatable)
        #[arg(long = "search-term")]
        search_terms: Vec<String>,
        trigger: String,
        expansion: String,
    },
    /// Remove an expansion
    Remove { trigger: String },
    /// List all expansions
    List {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Validate all configuration files without starting the daemon
    Check,
    /// Render a literal snippet to stdout without typing or contacting the daemon
    Render {
        /// Exact configured trigger (regex triggers are not supported)
        trigger: String,
        /// Match file path, absolute or relative to the current directory
        #[arg(long)]
        source: Option<std::path::PathBuf>,
        /// Explicit app profile name; omitted applies group selection without an app profile
        #[arg(long)]
        profile: Option<String>,
        /// Include source and Unicode character cursor offsets as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print a bundled JSON schema for YAML editor completion and validation
    Schema {
        #[arg(value_enum)]
        kind: SchemaKind,
    },
    /// Diagnose configuration, session, permissions, and runtime dependencies
    Doctor {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show the active application's title, class, and executable
    Detect,
    /// Signal running daemon to reload config
    Reload,
    /// Enable automatic expansion
    Enable,
    /// Pause automatic expansion
    Disable,
    /// Toggle automatic expansion
    Toggle,
    /// Insert a configured expansion into the focused application
    Paste {
        /// Wait for a launcher or panel to close before inserting
        #[arg(long, default_value_t = 150)]
        delay_ms: u64,
        /// Select a specific match file when the trigger is duplicated
        #[arg(long)]
        source: Option<String>,
        trigger: String,
    },
    /// Show daemon status
    Status {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Initialize configuration and install the systemd user service
    Install {
        /// Grant the active local desktop session keyboard access through udev (requires administrator authentication)
        #[arg(long)]
        keyboard_access: bool,
    },
    /// Stop and remove the user service while preserving configuration
    Uninstall,
    /// Manage persistent personal snippet groups
    Group {
        #[command(subcommand)]
        command: GroupCmd,
    },
    /// Install and manage Git-published snippet packs
    Pack {
        #[command(subcommand)]
        command: PackCmd,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SchemaKind {
    Config,
    Match,
}

#[derive(Subcommand)]
enum GroupCmd {
    /// List collection preferences and available member counts
    List {
        #[arg(long)]
        json: bool,
    },
    /// Enable a configured personal collection persistently
    Enable { name: String },
    /// Disable a configured personal collection persistently
    Disable { name: String },
    /// Toggle a configured personal collection persistently
    Toggle { name: String },
}

#[derive(Subcommand)]
enum PackCmd {
    /// Inspect and validate a pack without installing it
    Inspect {
        /// Git repository URL, or espanso:NAME for the official Hub
        source: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long = "ref")]
        git_ref: Option<String>,
    },
    /// Install a pack from a Git repository
    Install {
        /// Git repository URL, or espanso:NAME for the official Hub
        source: String,
        #[arg(long)]
        path: Option<String>,
        #[arg(long = "ref")]
        git_ref: Option<String>,
        /// Install without enabling its snippets
        #[arg(long)]
        disabled: bool,
    },
    /// List installed packs
    List {
        #[arg(long)]
        json: bool,
    },
    /// Update one installed pack, or every pack with --all
    Update {
        name: Option<String>,
        #[arg(long, conflicts_with = "name")]
        all: bool,
    },
    /// Enable an installed pack
    Enable { name: String },
    /// Disable an installed pack
    Disable { name: String },
    /// Remove an installed pack
    Remove { name: String },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    if matches!(cli.command, Some(Cmd::Install { .. })) && unsafe { libc::geteuid() } == 0 {
        anyhow::bail!("Run snipexpand install as your desktop user, not root. Use --keyboard-access to request administrator authentication for device permissions only.");
    }
    if !matches!(
        cli.command,
        Some(Cmd::Render { .. } | Cmd::Schema { .. } | Cmd::Check | Cmd::Group { .. })
    ) {
        ensure_config()?;
    }
    match cli.command {
        None => {
            // Daemon mode: run the tokio event loop
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?
                .block_on(async {
                    let config = config::Config::load_default()?;
                    daemon::run(config).await
                })
        }
        Some(cmd) => handle_cmd(cmd),
    }
}

fn handle_cmd(cmd: Cmd) -> anyhow::Result<()> {
    match cmd {
        Cmd::Init => init_config()?,
        Cmd::Group { command } => {
            let (request, json) = match command {
                GroupCmd::List { json } => (groups::Request::List, json),
                GroupCmd::Enable { name } => (groups::Request::Enable { name }, false),
                GroupCmd::Disable { name } => (groups::Request::Disable { name }, false),
                GroupCmd::Toggle { name } => (groups::Request::Toggle { name }, false),
            };
            let socket = ipc::socket_path().ok();
            let entries = groups::command(&config::Config::dir(), socket.as_deref(), &request)?;
            if json {
                println!("{}", serde_json::to_string(&entries)?);
            } else if entries.is_empty() {
                println!("No personal groups configured.");
            } else {
                for entry in entries {
                    println!(
                        "{}: {} ({} of {} members available)",
                        entry.name,
                        if entry.enabled { "enabled" } else { "disabled" },
                        entry.available,
                        entry.members
                    );
                }
            }
        }
        Cmd::List { json } => {
            let cfg = config::Config::load_default()?;
            let rows = list_entries(&cfg);
            if json {
                println!("{}", serde_json::to_string(&rows)?);
            } else if rows.is_empty() {
                println!("No expansions configured.");
                println!("Add one with: snipexpand add /trigger \"expansion text\"");
            } else {
                for row in rows {
                    println!(
                        "{:<20} => {:<36} [{}]",
                        row.trigger,
                        row.replacement.replace('\n', "\\n"),
                        row.source
                    );
                }
            }
        }

        Cmd::Check => {
            let cfg = config::Config::load_default()?;
            println!(
                "OK: {} match group(s), {} trigger(s), {} file(s)",
                cfg.matches.len(),
                cfg.matches
                    .iter()
                    .map(|item| item.triggers.len())
                    .sum::<usize>(),
                cfg.loaded_files.len()
            );
            print_config_warnings(&cfg);
        }

        Cmd::Render {
            trigger,
            source,
            profile,
            json,
        } => {
            let cfg = config::Config::load_default()?;
            let rendered = preview::render(&cfg, &trigger, source.as_deref(), profile.as_deref())?;
            if json {
                println!("{}", serde_json::to_string(&rendered)?);
            } else {
                use std::io::Write;
                std::io::stdout()
                    .lock()
                    .write_all(rendered.text.as_bytes())?;
            }
        }

        Cmd::Schema { kind } => {
            let schema = match kind {
                SchemaKind::Config => include_str!("../schemas/config.schema.json"),
                SchemaKind::Match => include_str!("../schemas/match.schema.json"),
            };
            use std::io::Write;
            std::io::stdout().lock().write_all(schema.as_bytes())?;
        }

        Cmd::Doctor { json } => doctor(json),

        Cmd::Detect => {
            let info = app::detect()?;
            println!("title: {}", info.title.as_deref().unwrap_or("<unknown>"));
            println!("class: {}", info.class.as_deref().unwrap_or("<unknown>"));
            println!("exec: {}", info.exec.as_deref().unwrap_or("<unknown>"));
        }

        Cmd::Add {
            label,
            search_terms,
            trigger,
            expansion,
        } => {
            let expansion = expansion.replace("\\n", "\n");
            config::Config::add_generated(&trigger, &expansion, label.as_deref(), &search_terms)?;
            config::Config::load_default()?;
            println!("Added: {} => {}", trigger, expansion.replace('\n', "\\n"));
            // Signal daemon to reload if running
            let _ = signal_daemon_reload();
        }

        Cmd::Remove { trigger } => {
            if config::Config::remove_generated(&trigger)? {
                config::Config::load_default()?;
                println!("Removed: {}", trigger);
                let _ = signal_daemon_reload();
            } else {
                anyhow::bail!("Trigger '{}' not found", trigger);
            }
        }

        Cmd::Reload => {
            let sock = ipc::socket_path()?;
            if !sock.exists() {
                anyhow::bail!("SnipExpand daemon is not running");
            }
            signal_daemon_reload().map_err(|e| anyhow::anyhow!("Could not reach daemon: {}", e))?;
            println!("Reloaded");
        }

        Cmd::Enable => set_daemon_enabled("enable")?,
        Cmd::Disable => set_daemon_enabled("disable")?,
        Cmd::Toggle => set_daemon_enabled("toggle")?,

        Cmd::Paste {
            delay_ms,
            source,
            trigger,
        } => {
            if delay_ms > 2000 {
                anyhow::bail!("delay-ms must be between 0 and 2000");
            }
            std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            let request = serde_json::json!({ "trigger": trigger, "source": source });
            let response = send_daemon_command(&format!("paste\t{request}"))
                .map_err(|error| anyhow::anyhow!("Could not reach daemon: {error}"))?;
            if response != "ok" {
                anyhow::bail!("{}", response.strip_prefix("error: ").unwrap_or(&response));
            }
        }

        Cmd::Status { json } => {
            let status = daemon_status()
                .map_err(|error| anyhow::anyhow!("SnipExpand daemon is not reachable: {error}"))?;
            if json {
                println!("{}", serde_json::to_string(&status)?);
            } else {
                println!("SnipExpand daemon is running");
                println!(
                    "expansion: {}",
                    if status.enabled { "enabled" } else { "paused" }
                );
                println!("version: {}", status.version);
                println!("pid: {}", status.pid);
                println!("injection backend: {}", status.injection_backend);
                println!(
                    "matches: {} group(s), {} trigger(s), {} file(s)",
                    status.match_groups, status.triggers, status.files
                );
                println!(
                    "configuration: {}",
                    if status.config_valid {
                        "valid"
                    } else {
                        "INVALID (last valid configuration remains active)"
                    }
                );
            }
        }

        Cmd::Install { keyboard_access } => {
            if keyboard_access {
                permissions::install_keyboard_access()?;
            }
            install_service()?;
        }
        Cmd::Uninstall => {
            uninstall_service()?;
        }
        Cmd::Pack { command } => match command {
            PackCmd::Inspect {
                source,
                path,
                git_ref,
            } => packs::inspect(&source, path.as_deref(), git_ref.as_deref())?,
            PackCmd::Install {
                source,
                path,
                git_ref,
                disabled,
            } => packs::install(&source, path.as_deref(), git_ref.as_deref(), !disabled)?,
            PackCmd::List { json } => packs::list(json)?,
            PackCmd::Update { name, all } => {
                if !all && name.is_none() {
                    anyhow::bail!("provide a pack name or --all");
                }
                packs::update(name.as_deref())?;
            }
            PackCmd::Enable { name } => packs::set_enabled(&name, true)?,
            PackCmd::Disable { name } => packs::set_enabled(&name, false)?,
            PackCmd::Remove { name } => packs::remove(&name)?,
        },
    }
    Ok(())
}

fn set_daemon_enabled(command: &str) -> anyhow::Result<()> {
    let response = send_daemon_command(command)
        .map_err(|error| anyhow::anyhow!("Could not reach daemon: {error}"))?;
    println!("SnipExpand {response}");
    Ok(())
}

fn print_config_warnings(config: &config::Config) {
    for duplicate in config.duplicate_triggers() {
        println!(
            "WARNING: trigger '{}' has {} matches; automatic typing requires an app profile to leave one match active",
            duplicate.trigger,
            duplicate.sources.len()
        );
    }
    for warning in config.unreachable_triggers() {
        println!(
            "WARNING: trigger '{}' in {} is unreachable in immediate mode because '{}' in {} expands first",
            warning.trigger,
            warning.source.display(),
            warning.blocking_trigger,
            warning.blocking_source.display()
        );
    }
}

fn init_config() -> anyhow::Result<()> {
    let dir = config::Config::dir();
    let match_dir = config::Config::match_dir();
    std::fs::create_dir_all(&match_dir)?;
    let settings = dir.join("config.yml");
    let matches = match_dir.join("base.yml");
    write_new(
        &settings,
        "trigger_mode: space\nterminators: [space]\ninjection_backend: auto\nnon_bmp_input: auto\nfcitx_sensitive_hint: allow\ninjection_delay_ms: 1\nwayland_injection_delay_ms: 0\nuinput_injection_delay_ms: 1\ninjection_settle_ms: 10\ncompose_delay_ms: 5\ncompose_settle_ms: 10\n",
    )?;
    write_new(
        &matches,
        "matches:\n  - trigger: \";hello\"\n    replace: \"Hello from SnipExpand!\"\n",
    )?;
    config::Config::load_default()?;
    println!("Configuration ready at {}", dir.display());
    Ok(())
}

fn ensure_config() -> anyhow::Result<()> {
    let dir = config::Config::dir();
    let fresh = !dir.exists();
    let match_dir = config::Config::match_dir();
    std::fs::create_dir_all(&match_dir)?;

    let settings = dir.join("config.yml");
    if !settings.exists() {
        write_new(
            &settings,
            "trigger_mode: space\nterminators: [space]\ninjection_backend: auto\nnon_bmp_input: auto\nfcitx_sensitive_hint: allow\ninjection_delay_ms: 1\nwayland_injection_delay_ms: 0\nuinput_injection_delay_ms: 1\ninjection_settle_ms: 10\ncompose_delay_ms: 5\ncompose_settle_ms: 10\n",
        )?;
    }

    if fresh {
        let matches = match_dir.join("base.yml");
        write_new(
            &matches,
            "matches:\n  - trigger: \";hello\"\n    replace: \"Hello from SnipExpand!\"\n",
        )?;
    }

    let skill_path = dir.join("SKILL.md");
    let skill = include_str!("../skills/snipexpand-shortcuts.md");
    write_if_changed(&skill_path, skill)?;

    Ok(())
}

fn write_if_changed(path: &std::path::Path, contents: &str) -> anyhow::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents) {
        std::fs::write(path, contents)?;
    }
    Ok(())
}

fn write_new(path: &std::path::Path, contents: &str) -> anyhow::Result<()> {
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(contents.as_bytes())?;
            println!("Created: {}", path.display());
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            println!("Kept existing: {}", path.display());
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[derive(Debug, serde::Serialize)]
struct ListEntry {
    trigger: String,
    #[serde(skip_serializing_if = "is_false")]
    regex: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    search_terms: Vec<String>,
    replacement: String,
    source: String,
    generated: bool,
    editable: bool,
    available: bool,
    groups: Vec<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn list_entries(config: &config::Config) -> Vec<ListEntry> {
    let generated_path = config::Config::generated_path();
    let active = config.active_match_indices(None);
    let mut rows = config
        .matches
        .iter()
        .enumerate()
        .flat_map(|(index, item)| {
            let available = active.contains(&index);
            let generated = item.source == generated_path;
            item.triggers
                .iter()
                .map(|trigger| (trigger.clone(), false))
                .chain(item.regex.iter().map(|pattern| (pattern.clone(), true)))
                .map(move |(trigger, regex)| ListEntry {
                    trigger,
                    regex,
                    label: item.label.clone(),
                    search_terms: item.search_terms.clone(),
                    replacement: item.replace.clone(),
                    source: item.source.display().to_string(),
                    generated,
                    editable: generated,
                    available,
                    groups: config.groups_for_source(&item.source),
                })
        })
        .collect::<Vec<_>>();
    rows.sort_by(|left, right| left.trigger.cmp(&right.trigger));
    rows
}

#[derive(Debug, serde::Serialize)]
struct DoctorCheck {
    id: &'static str,
    label: &'static str,
    ok: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    optional: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<&'static str>,
}

#[derive(Debug, serde::Serialize)]
struct DoctorReport {
    ok: bool,
    checks: Vec<DoctorCheck>,
}

struct DoctorEnvironment {
    wayland_session: bool,
    wayland_virtual_keyboard: bool,
    keyboard_access: anyhow::Result<usize>,
    uinput_writable: bool,
    wtype_installed: bool,
    config_error: Option<String>,
    daemon_error: Option<String>,
    fcitx5_bridge_installed: bool,
    fcitx5_bridge_loaded: bool,
}

fn build_doctor_report(env: DoctorEnvironment) -> DoctorReport {
    let mut virtual_keyboard_check = doctor_optional_check(
        "wayland_virtual_keyboard",
        "Wayland virtual keyboard",
        env.wayland_virtual_keyboard,
        Some(
            "Compositor does not support virtual-keyboard-v1; SnipExpand uses /dev/uinput instead"
                .to_string(),
        ),
        "Ensure /dev/uinput is writable (run snipexpand install --keyboard-access)",
    );
    if !env.wayland_session {
        virtual_keyboard_check.detail = None;
        virtual_keyboard_check.fix = None;
    }

    // Only treat /dev/uinput as required when virtual-keyboard-v1 is unavailable
    // (GNOME, KDE Plasma); otherwise Wayland handles injection without it.
    let uinput_check = if env.wayland_virtual_keyboard {
        doctor_optional_check(
            "uinput_writable",
            "/dev/uinput writable",
            env.uinput_writable,
            Some("Optional while Wayland virtual-keyboard-v1 is available".to_string()),
            "Run snipexpand install --keyboard-access if you also need the /dev/uinput fallback",
        )
    } else {
        doctor_check(
            "uinput_writable",
            "/dev/uinput writable",
            env.uinput_writable,
            Some(
                "Required because this compositor does not support virtual-keyboard-v1".to_string(),
            ),
            "Run snipexpand install --keyboard-access from your local desktop session (or grant write access to /dev/uinput)",
        )
    };

    // wtype relies on virtual-keyboard-v1, so never report it green on GNOME/KDE
    // even when the wtype binary is installed. Without an active Wayland session,
    // compositor capability is unknown, so just report whether wtype is installed.
    let wtype_check = if !env.wayland_session {
        doctor_optional_check(
            "wtype",
            "wtype Unicode fallback",
            env.wtype_installed,
            Some(
                "Wayland session not active; compositor support will be checked inside Wayland"
                    .to_string(),
            ),
            "Install wtype if your compositor supports virtual-keyboard-v1",
        )
    } else if env.wayland_virtual_keyboard {
        doctor_check(
            "wtype",
            "wtype Unicode fallback",
            env.wtype_installed,
            None,
            "Install wtype",
        )
    } else {
        doctor_optional_check(
            "wtype",
            "wtype Unicode fallback",
            false,
            Some(
                "Compositor does not support virtual-keyboard-v1; wtype cannot inject text here (Unicode uses Fcitx5 or uinput compose)"
                    .to_string(),
            ),
            "Install Fcitx5 or use applications that support Ctrl+Shift+U Unicode compose",
        )
    };

    let checks = vec![
        doctor_check(
            "wayland_session",
            "Wayland session",
            env.wayland_session,
            None,
            "Log in to a Wayland session",
        ),
        virtual_keyboard_check,
        keyboard_access_check(env.keyboard_access),
        uinput_check,
        wtype_check,
        doctor_check(
            "configuration",
            "configuration",
            env.config_error.is_none(),
            env.config_error,
            "Run snipexpand check and correct the reported configuration error",
        ),
        doctor_check(
            "daemon",
            "daemon",
            env.daemon_error.is_none(),
            env.daemon_error,
            "Run snipexpand install or restart the snipexpand user service",
        ),
        doctor_optional_check(
            "fcitx5_bridge_installed",
            "Fcitx5 flash-free Unicode bridge installed",
            env.fcitx5_bridge_installed,
            None,
            "Run snipexpand install to add the optional Chromium/Electron bridge",
        ),
        doctor_optional_check(
            "fcitx5_bridge_loaded",
            "Fcitx5 flash-free Unicode bridge loaded",
            env.fcitx5_bridge_loaded,
            None,
            "Run snipexpand install; if Fcitx5 cannot refresh the addon, start a new session",
        ),
    ];
    DoctorReport {
        ok: checks.iter().all(|check| check.ok || check.optional),
        checks,
    }
}

fn format_daemon_error(error: &anyhow::Error) -> String {
    if error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    {
        return "Daemon is not running (IPC socket not found)".to_string();
    }
    error.to_string()
}

fn doctor(json: bool) {
    let wayland_session = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let wayland_virtual_keyboard =
        wayland_session && injector::compositor_supports_virtual_keyboard();
    let config_result = config::Config::load_default();
    let daemon_result = daemon_status();
    let report = build_doctor_report(DoctorEnvironment {
        wayland_session,
        wayland_virtual_keyboard,
        keyboard_access: keyboard::accessible_keyboard_count(),
        uinput_writable: can_open_uinput(),
        wtype_installed: command_exists("wtype"),
        config_error: config_result.err().map(|error| error.to_string()),
        daemon_error: daemon_result.err().map(|error| format_daemon_error(&error)),
        fcitx5_bridge_installed: fcitx5::addon_installed(),
        fcitx5_bridge_loaded: fcitx5::bridge_is_loaded(),
    });

    if json {
        println!(
            "{}",
            serde_json::to_string(&report).expect("doctor report is serializable")
        );
    } else {
        for check in &report.checks {
            let marker = if check.ok {
                "✓"
            } else if check.optional {
                "○"
            } else {
                "✗"
            };
            println!("{marker} {}", check.label);
            if let Some(detail) = &check.detail {
                println!("  {detail}");
            }
            if let Some(fix) = check.fix {
                println!("  {fix}");
            }
        }
    }
    if !report.ok {
        std::process::exit(1);
    }
}

fn doctor_check(
    id: &'static str,
    label: &'static str,
    ok: bool,
    detail: Option<String>,
    fix: &'static str,
) -> DoctorCheck {
    DoctorCheck {
        id,
        label,
        ok,
        optional: false,
        detail: (!ok).then_some(detail).flatten(),
        fix: (!ok).then_some(fix),
    }
}

fn doctor_optional_check(
    id: &'static str,
    label: &'static str,
    ok: bool,
    detail: Option<String>,
    fix: &'static str,
) -> DoctorCheck {
    let mut check = doctor_check(id, label, ok, detail, fix);
    check.optional = true;
    check
}

fn command_exists(name: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
}

fn keyboard_access_check(result: anyhow::Result<usize>) -> DoctorCheck {
    let (ok, detail) = match result {
        Ok(count) => (
            count > 0,
            (count == 0).then(|| "No readable keyboard devices were found".to_owned()),
        ),
        Err(error) => (false, Some(error.to_string())),
    };
    doctor_check(
        "keyboard_access",
        "Keyboard read access",
        ok,
        detail,
        "Connect a keyboard and run snipexpand install --keyboard-access from your local desktop session",
    )
}

fn can_open_uinput() -> bool {
    std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/uinput")
        .is_ok()
}

fn signal_daemon_reload() -> anyhow::Result<()> {
    let sock = ipc::socket_path()?;
    if !sock.exists() {
        return Ok(()); // Daemon not running, config will be read on next start
    }
    let response = send_daemon_command("reload")?;
    if response != "ok" {
        anyhow::bail!("reload failed: {response}");
    }
    Ok(())
}

fn send_daemon_command(command: &str) -> anyhow::Result<String> {
    use std::io::{BufRead, BufReader, Write};
    use std::time::Duration;

    let mut stream = std::os::unix::net::UnixStream::connect(ipc::socket_path()?)?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    writeln!(stream, "{command}")?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    Ok(response.trim_end().to_string())
}

fn daemon_status() -> anyhow::Result<ipc::DaemonStatus> {
    use std::io::{BufRead, BufReader, Write};
    use std::time::Duration;

    let sock = ipc::socket_path()?;
    let mut stream = std::os::unix::net::UnixStream::connect(&sock)?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    stream.write_all(b"status\n")?;
    stream.shutdown(std::net::Shutdown::Write)?;

    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    if response.is_empty() {
        anyhow::bail!("daemon returned no status response");
    }
    serde_json::from_str(response.trim_end()).map_err(Into::into)
}

fn install_service() -> anyhow::Result<()> {
    match fcitx5::install_addon() {
        Ok(fcitx5::AddonInstallResult::Installed { loaded: true }) => {
            println!("Installed and loaded the Fcitx5 flash-free Unicode bridge.");
        }
        Ok(fcitx5::AddonInstallResult::Installed { loaded: false }) => {
            println!(
                "Installed the Fcitx5 Unicode bridge. It will load with the next Fcitx5 session."
            );
        }
        Ok(fcitx5::AddonInstallResult::Unavailable(reason)) => {
            println!("Optional Fcitx5 Unicode bridge unavailable: {reason}");
        }
        Err(error) => {
            println!("Could not install the optional Fcitx5 Unicode bridge: {error}");
        }
    }

    let binary = std::env::current_exe()?;
    let service = service_definition(&binary);
    let service_path = service_path()?;
    let service_dir = service_path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("systemd user service path has no parent"))?;
    std::fs::create_dir_all(service_dir)?;
    std::fs::write(&service_path, &service)?;
    println!("Wrote: {}", service_path.display());

    run_systemctl(&["daemon-reload"])?;
    run_systemctl(&["enable", "snipexpand.service"])?;
    // `enable --now` does not restart an already active service. An explicit
    // restart guarantees that upgrades run the invoking binary.
    run_systemctl(&["restart", "snipexpand.service"])?;
    wait_for_daemon()?;

    let access = keyboard_access_check(keyboard::accessible_keyboard_count());
    if !access.ok {
        anyhow::bail!("Service installed, but automatic expansion is not ready: {}. {}. Run snipexpand doctor for diagnostics.", access.detail.as_deref().unwrap_or("keyboard access is missing"), access.fix.unwrap_or_default());
    }
    println!("SnipExpand service installed and started; keyboard access verified.");
    Ok(())
}

fn service_failed() -> bool {
    std::process::Command::new("systemctl")
        .args(["--user", "is-active", "snipexpand.service"])
        .output()
        .is_ok_and(|output| String::from_utf8_lossy(&output.stdout).trim() == "failed")
}

fn recent_daemon_journal() -> Option<String> {
    let output = std::process::Command::new("journalctl")
        .args([
            "--user",
            "-u",
            "snipexpand.service",
            "-n",
            "15",
            "--no-pager",
            "-o",
            "cat",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn format_daemon_startup_error(
    connect_error: &anyhow::Error,
    journal: Option<&str>,
    virtual_keyboard: bool,
    uinput_writable: bool,
) -> String {
    let mut lines = vec!["service started, but the daemon did not become ready".to_string()];
    if !virtual_keyboard && !uinput_writable {
        lines.push(
            "This Wayland compositor does not support virtual-keyboard-v1 and /dev/uinput is not writable. Run `snipexpand install --keyboard-access` from your local desktop session."
                .to_string(),
        );
    }
    if let Some(journal) = journal {
        if let Some(error_line) = journal
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| {
                !line.is_empty()
                    && (line.contains("Error")
                        || line.contains("ERROR")
                        || line.contains("Failed")
                        || line.contains("failed"))
            })
            .or_else(|| {
                journal
                    .lines()
                    .rev()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
            })
        {
            lines.push(format!("Daemon log: {error_line}"));
        }
    } else {
        lines.push(format!(
            "Status check: {}",
            format_daemon_error(connect_error)
        ));
    }
    lines.push("Inspect full logs with: journalctl --user -u snipexpand.service -n 30".to_string());
    lines.join("\n")
}

fn wait_for_daemon() -> anyhow::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        match daemon_status() {
            Ok(_) => return Ok(()),
            // Stop polling immediately when systemd marks the unit failed and pull
            // journalctl output so raw socket ENOENT never hides /dev/uinput errors.
            Err(error) if std::time::Instant::now() < deadline && !service_failed() => {
                std::thread::sleep(std::time::Duration::from_millis(50));
                drop(error);
            }
            Err(error) => {
                let virtual_keyboard = std::env::var_os("WAYLAND_DISPLAY").is_some()
                    && injector::compositor_supports_virtual_keyboard();
                let uinput_writable = can_open_uinput();
                let journal = recent_daemon_journal();
                anyhow::bail!(
                    "{}",
                    format_daemon_startup_error(
                        &error,
                        journal.as_deref(),
                        virtual_keyboard,
                        uinput_writable,
                    )
                );
            }
        }
    }
}

fn service_definition(binary: &std::path::Path) -> String {
    let binary = binary
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!(
        r#"[Unit]
Description=SnipExpand Wayland text expander
Documentation=https://github.com/silouanwright/snipexpand
After=graphical-session.target

[Service]
Type=simple
ExecStart="{}"
Restart=on-failure
RestartSec=2s
StandardOutput=journal
StandardError=journal

[Install]
WantedBy=graphical-session.target
"#,
        binary
    )
}

fn service_path() -> anyhow::Result<std::path::PathBuf> {
    let config_home = match std::env::var("XDG_CONFIG_HOME") {
        Ok(value) => std::path::PathBuf::from(value),
        Err(_) => {
            let home = std::env::var("HOME")
                .map_err(|_| anyhow::anyhow!("HOME environment variable is not set"))?;
            std::path::PathBuf::from(home).join(".config")
        }
    };
    Ok(config_home
        .join("systemd")
        .join("user")
        .join("snipexpand.service"))
}

fn run_systemctl(arguments: &[&str]) -> anyhow::Result<()> {
    let status = std::process::Command::new("systemctl")
        .arg("--user")
        .args(arguments)
        .status()?;
    if !status.success() {
        anyhow::bail!("systemctl --user {} failed", arguments.join(" "));
    }
    Ok(())
}

fn uninstall_service() -> anyhow::Result<()> {
    let service_path = service_path()?;
    if service_path.exists() {
        run_systemctl(&["disable", "--now", "snipexpand.service"])?;
    }
    if service_path.exists() {
        std::fs::remove_file(&service_path)?;
        println!("Removed: {}", service_path.display());
    } else {
        println!("SnipExpand user service was already removed.");
    }
    run_systemctl(&["daemon-reload"])?;
    println!("SnipExpand service removed. Configuration was preserved.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_uses_the_invoking_binary_and_restarts_on_failure() {
        let definition = service_definition(std::path::Path::new("/tmp/Snip Expand/%i/bin"));
        assert!(definition.contains("ExecStart=\"/tmp/Snip Expand/%%i/bin\""));
        assert!(definition.contains("Restart=on-failure"));
        assert!(definition.contains("WantedBy=graphical-session.target"));
    }

    #[test]
    fn unchanged_generated_files_are_not_rewritten() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("skill.md");
        write_if_changed(&path, "same").unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        write_if_changed(&path, "same").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
    }

    #[test]
    fn keyboard_diagnostics_require_a_readable_keyboard() {
        let accessible = keyboard_access_check(Ok(2));
        assert!(accessible.ok);
        assert_eq!(accessible.id, "keyboard_access");
        assert!(accessible.fix.is_none());

        let empty = keyboard_access_check(Ok(0));
        assert!(!empty.ok);
        assert!(empty.fix.unwrap().contains("--keyboard-access"));

        let denied = keyboard_access_check(Err(std::io::Error::from(
            std::io::ErrorKind::PermissionDenied,
        )
        .into()));
        assert!(!denied.ok);
        assert!(denied.detail.unwrap().contains("permission denied"));
    }

    #[test]
    fn keyboard_permission_install_requires_an_explicit_flag() {
        assert!(matches!(
            Cli::try_parse_from(["snipexpand", "install"])
                .unwrap()
                .command,
            Some(Cmd::Install {
                keyboard_access: false
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["snipexpand", "install", "--keyboard-access"])
                .unwrap()
                .command,
            Some(Cmd::Install {
                keyboard_access: true
            })
        ));
    }

    #[test]
    fn doctor_check_only_exposes_failure_guidance_when_needed() {
        let passing = doctor_check("daemon", "daemon", true, None, "Restart it");
        assert!(passing.fix.is_none());
        assert!(!passing.optional);

        let failing = doctor_check(
            "daemon",
            "daemon",
            false,
            Some("not reachable".to_string()),
            "Restart it",
        );
        assert_eq!(failing.detail.as_deref(), Some("not reachable"));
        assert_eq!(failing.fix, Some("Restart it"));
        assert!(!failing.optional);

        let optional = doctor_optional_check(
            "bridge",
            "bridge",
            false,
            Some("not installed".to_string()),
            "Install it",
        );
        assert!(optional.optional);
    }

    #[test]
    fn list_entries_are_sorted_and_mark_only_generated_matches_editable() {
        let generated = config::Config::generated_path();
        let handwritten = generated.parent().unwrap().join("personal.yml");
        let make_match = |trigger: &str, source: std::path::PathBuf| config::Match {
            triggers: vec![trigger.to_string()],
            regex: None,
            label: Some(format!("Label for {trigger}")),
            search_terms: vec!["example".into()],
            replace: format!("{trigger} replacement"),
            vars: Vec::new(),
            word: false,
            left_word: false,
            right_word: false,
            propagate_case: false,
            uppercase_style: config::UppercaseStyle::Uppercase,
            newline_mode: None,
            source,
        };
        let config = config::Config {
            matches: vec![make_match(";z", handwritten), make_match(";a", generated)],
            ..Default::default()
        };

        let entries = list_entries(&config);

        assert_eq!(entries[0].trigger, ";a");
        assert_eq!(entries[0].label.as_deref(), Some("Label for ;a"));
        assert_eq!(entries[0].search_terms, ["example"]);
        assert!(entries[0].editable);
        assert!(!entries[1].editable);
    }

    #[test]
    fn doctor_report_adapts_to_compositor_capabilities() {
        fn check<'a>(report: &'a DoctorReport, id: &str) -> &'a DoctorCheck {
            report.checks.iter().find(|c| c.id == id).unwrap()
        }

        // wlroots / Hyprland: virtual-keyboard-v1 available, /dev/uinput optional.
        let hyprland = build_doctor_report(DoctorEnvironment {
            wayland_session: true,
            wayland_virtual_keyboard: true,
            keyboard_access: Ok(1),
            uinput_writable: false,
            wtype_installed: true,
            config_error: None,
            daemon_error: None,
            fcitx5_bridge_installed: false,
            fcitx5_bridge_loaded: false,
        });
        assert!(hyprland.ok);
        assert!(check(&hyprland, "uinput_writable").optional);
        assert!(!check(&hyprland, "wtype").optional);

        // Fedora / GNOME missing /dev/uinput access and daemon not running.
        let gnome = build_doctor_report(DoctorEnvironment {
            wayland_session: true,
            wayland_virtual_keyboard: false,
            keyboard_access: Ok(1),
            uinput_writable: false,
            wtype_installed: false,
            config_error: None,
            daemon_error: Some(format_daemon_error(&anyhow::Error::from(
                std::io::Error::from(std::io::ErrorKind::NotFound),
            ))),
            fcitx5_bridge_installed: false,
            fcitx5_bridge_loaded: false,
        });
        assert!(!gnome.ok);
        assert!(!check(&gnome, "uinput_writable").optional);
        assert!(check(&gnome, "uinput_writable")
            .fix
            .unwrap()
            .contains("--keyboard-access"));
        assert!(check(&gnome, "wtype").optional);
        assert!(!check(&gnome, "wtype").ok);
        assert_eq!(
            check(&gnome, "daemon").detail.as_deref(),
            Some("Daemon is not running (IPC socket not found)")
        );

        // KDE Plasma with /dev/uinput ready and wtype installed: wtype is still honestly optional/unusable.
        let kde = build_doctor_report(DoctorEnvironment {
            wayland_session: true,
            wayland_virtual_keyboard: false,
            keyboard_access: Ok(1),
            uinput_writable: true,
            wtype_installed: true,
            config_error: None,
            daemon_error: None,
            fcitx5_bridge_installed: false,
            fcitx5_bridge_loaded: false,
        });
        assert!(kde.ok);
        assert!(check(&kde, "wtype").optional);
        assert!(!check(&kde, "wtype").ok);
    }

    #[test]
    fn startup_error_explains_missing_uinput_and_journal_failure() {
        let connect_error = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        let msg = format_daemon_startup_error(
            &connect_error,
            Some("starting daemon\nError: Failed to open /dev/uinput"),
            false,
            false,
        );
        assert!(msg.contains("virtual-keyboard-v1"));
        assert!(msg.contains("snipexpand install --keyboard-access"));
        assert!(msg.contains("Failed to open /dev/uinput"));
        assert!(msg.contains("journalctl --user -u snipexpand.service"));
    }
}
