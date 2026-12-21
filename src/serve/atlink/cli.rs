//! `clat link` 终端子命令入口（bind / status / unbind / trust-key），全三语本地化。

use crate::i18n::{LocaleContext, UiMessage};
use crate::im::atlink::{
    DEFAULT_ATLINK_HUB_URL, default_machine_label, detail_level_as_str, validate_hub_url,
    validate_machine_label,
};
use crate::{ApplicationError, BootstrapApplication, Project, TrustedProjectApplication};
use atlink_client::{
    BindConfirmPrompt, BindDisplayInfo, BindInteraction, BindOptions, BoundIdentity, ClientError,
    bind_independent_owner_key, perform_device_bind,
};
use atlink_core::wire::ClientSoftwareInfo;
use atlink_core::{Ed25519PublicKey, Ed25519Signature};
use std::io::{self, BufRead, Write};

enum LinkAction {
    Status,
    Unbind,
    Bind {
        hub_url: String,
        machine_label: String,
        replace: bool,
    },
    TrustKey {
        pub_key_hex: String,
        sig_b64: String,
    },
    RemoteHistory {
        enabled: bool,
    },
    RemoteMemory {
        enabled: bool,
    },
}

/// 执行 `clat link <action>`，返回进程退出码。
pub fn run_link_command_with_locale<I>(project: Project, args: I, locale: LocaleContext) -> u8
where
    I: IntoIterator<Item = String>,
{
    let action = match parse_action(args, locale) {
        Ok(action) => action,
        Err(code) => return code,
    };
    let bootstrap = match BootstrapApplication::open_default(project) {
        Ok(bootstrap) => bootstrap.with_permission_modes(),
        Err(error) => {
            eprintln!("clat: {error}");
            return 1;
        }
    };
    let application = match bootstrap.into_trusted() {
        Ok(application) => application,
        Err(error) => {
            eprintln!("clat: {error}");
            return 1;
        }
    };
    let action_ok = match execute_action(&application, action, locale) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("clat: {error}");
            false
        }
    };
    let close_ok = match application.close() {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "{}",
                locale
                    .render(&UiMessage::new("cli.close_failure").arg("detail", error.to_string()))
            );
            false
        }
    };
    if action_ok && close_ok { 0 } else { 1 }
}

fn parse_action<I>(args: I, locale: LocaleContext) -> Result<LinkAction, u8>
where
    I: IntoIterator<Item = String>,
{
    let words: Vec<String> = args.into_iter().collect();
    let Some(cmd) = words.first().map(String::as_str) else {
        eprintln!("{}", locale.text("cli.link_usage"));
        return Err(2);
    };
    match cmd {
        "-h" | "--help" | "help" if words.len() == 1 => {
            println!("{}", locale.text("cli.link_usage"));
            Err(0)
        }
        "status" if words.len() == 1 => Ok(LinkAction::Status),
        "unbind" if words.as_slice() == ["unbind", "--confirm"] => Ok(LinkAction::Unbind),
        "bind" => parse_bind_args(&words[1..], locale),
        "trust-key" => parse_trust_key_args(&words[1..], locale),
        "memory" | "history" => match words
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["history", "on"] => Ok(LinkAction::RemoteHistory { enabled: true }),
            ["history", "off"] => Ok(LinkAction::RemoteHistory { enabled: false }),
            ["memory", "on"] => Ok(LinkAction::RemoteMemory { enabled: true }),
            ["memory", "off"] => Ok(LinkAction::RemoteMemory { enabled: false }),
            _ => {
                eprintln!(
                    "{}",
                    locale.render(&UiMessage::new("cli.link_args").arg("action", cmd))
                );
                Err(2)
            }
        },
        "status" | "unbind" => {
            eprintln!(
                "{}",
                locale.render(&UiMessage::new("cli.link_args").arg("action", cmd))
            );
            Err(2)
        }
        other => {
            eprintln!(
                "{}",
                locale.render(&UiMessage::new("cli.link_unknown").arg("action", other))
            );
            eprintln!("{}", locale.text("cli.link_usage"));
            Err(2)
        }
    }
}

fn parse_bind_args(args: &[String], locale: LocaleContext) -> Result<LinkAction, u8> {
    let mut hub_url = DEFAULT_ATLINK_HUB_URL.to_owned();
    let mut machine_label = default_machine_label();
    let mut replace = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--replace" => replace = true,
            "--hub-url" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        locale.render(&UiMessage::new("cli.link_args").arg("action", "bind"))
                    );
                    return Err(2);
                };
                hub_url = match validate_hub_url(val, false) {
                    Ok(valid) => valid,
                    Err(error) => {
                        eprintln!("clat: {error}");
                        return Err(2);
                    }
                };
                i += 1;
            }
            "--machine-label" => {
                let Some(val) = args.get(i + 1) else {
                    eprintln!(
                        "{}",
                        locale.render(&UiMessage::new("cli.link_args").arg("action", "bind"))
                    );
                    return Err(2);
                };
                machine_label = match validate_machine_label(val) {
                    Ok(valid) => valid,
                    Err(error) => {
                        eprintln!("clat: {error}");
                        return Err(2);
                    }
                };
                i += 1;
            }
            _ => {
                eprintln!(
                    "{}",
                    locale.render(&UiMessage::new("cli.link_args").arg("action", "bind"))
                );
                return Err(2);
            }
        }
        i += 1;
    }
    Ok(LinkAction::Bind {
        hub_url,
        machine_label,
        replace,
    })
}

fn parse_trust_key_args(args: &[String], locale: LocaleContext) -> Result<LinkAction, u8> {
    let mut aal2 = false;
    let mut pub_key_hex = None;
    let mut sig_b64 = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--aal2" => aal2 = true,
            "--pub-key" => {
                pub_key_hex = args.get(i + 1).cloned();
                i += 1;
            }
            "--sig" => {
                sig_b64 = args.get(i + 1).cloned();
                i += 1;
            }
            _ => {
                eprintln!(
                    "{}",
                    locale.render(&UiMessage::new("cli.link_args").arg("action", "trust-key"))
                );
                return Err(2);
            }
        }
        i += 1;
    }
    let (true, Some(pub_key_hex), Some(sig_b64)) = (aal2, pub_key_hex, sig_b64) else {
        eprintln!(
            "{}",
            locale.render(&UiMessage::new("cli.link_args").arg("action", "trust-key"))
        );
        return Err(2);
    };
    Ok(LinkAction::TrustKey {
        pub_key_hex,
        sig_b64,
    })
}

fn execute_action(
    application: &TrustedProjectApplication,
    action: LinkAction,
    locale: LocaleContext,
) -> Result<(), ApplicationError> {
    match action {
        LinkAction::Status => print_status(application, locale),
        LinkAction::Unbind => {
            application.revoke_atlink_binding()?;
            println!("{}", locale.text("cli.link_removed"));
            Ok(())
        }
        LinkAction::Bind {
            hub_url,
            machine_label,
            replace,
        } => run_bind(application, hub_url, machine_label, replace, locale),
        LinkAction::TrustKey {
            pub_key_hex,
            sig_b64,
        } => run_trust_key(application, &pub_key_hex, &sig_b64, locale),
        LinkAction::RemoteHistory { enabled } => {
            let mut policy = application.atlink_policy()?;
            policy.remote_history_enabled = enabled;
            application.set_atlink_policy(policy)?;
            println!(
                "{}",
                locale.text(if enabled {
                    "cli.link_history_on"
                } else {
                    "cli.link_history_off"
                })
            );
            Ok(())
        }
        LinkAction::RemoteMemory { enabled } => {
            let mut policy = application.atlink_policy()?;
            policy.remote_memory_enabled = enabled;
            application.set_atlink_policy(policy)?;
            println!(
                "{}",
                locale.text(if enabled {
                    "cli.link_memory_on"
                } else {
                    "cli.link_memory_off"
                })
            );
            Ok(())
        }
    }
}

fn print_status(
    application: &TrustedProjectApplication,
    locale: LocaleContext,
) -> Result<(), ApplicationError> {
    let status = application.atlink_status()?;
    let state_label = locale.text(if status.bound {
        "cli.link_bound"
    } else {
        "cli.link_unbound"
    });
    let receiving_label = locale.text(if status.receiving {
        "cli.link_receiving_on"
    } else {
        "cli.link_receiving_off"
    });
    println!(
        "{}",
        locale.render(
            &UiMessage::new("cli.link_status")
                .arg("state", state_label)
                .arg("hub", status.hub_url)
                .arg("receiving", receiving_label)
                .arg("keys", status.owner_key_count)
                .arg("detail", detail_level_as_str(status.policy.detail_level))
        )
    );
    Ok(())
}

fn run_bind(
    application: &TrustedProjectApplication,
    hub_url: String,
    machine_label: String,
    replace: bool,
    locale: LocaleContext,
) -> Result<(), ApplicationError> {
    if application.atlink_status()?.bound && !replace {
        return Err(ApplicationError::from_message(
            locale.text("cli.link_existing"),
        ));
    }
    let opts = BindOptions {
        hub_url,
        state_dir: application.atlink_state_dir(),
        machine_label: machine_label.clone(),
        software: ClientSoftwareInfo {
            name: "clat".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        },
        allow_loopback: false,
        max_poll_attempts: 180,
        poll_interval_override_ms: None,
    };
    let mut ui = LocalizedTerminalBindInteraction { locale };
    let identity = perform_device_bind(&opts, &mut ui)
        .map_err(|error| ApplicationError::from_message(error.to_string()))?;
    application.record_atlink_bound(&machine_label)?;
    application.set_atlink_receiving(true)?;
    println!(
        "{}",
        locale.render(
            &UiMessage::new("cli.link_confirmed")
                .arg("agent_id", identity.agent_id)
                .arg("hub", identity.hub_url)
        )
    );
    println!("{}", locale.text("cli.link_next"));
    Ok(())
}

fn run_trust_key(
    application: &TrustedProjectApplication,
    pub_key_hex: &str,
    sig_b64: &str,
    locale: LocaleContext,
) -> Result<(), ApplicationError> {
    let state_dir = application.atlink_state_dir();
    let mut identity = BoundIdentity::load_from_dir(&state_dir)
        .map_err(|error| ApplicationError::from_message(error.to_string()))?;
    let pub_key = Ed25519PublicKey::from_hex(pub_key_hex)
        .map_err(|error| ApplicationError::from_message(error.to_string()))?;
    let sig = Ed25519Signature::from_base64(sig_b64)
        .map_err(|error| ApplicationError::from_message(error.to_string()))?;
    let mut ui = LocalizedTerminalBindInteraction { locale };
    let key_id = bind_independent_owner_key(&mut identity, &state_dir, pub_key, &sig, &mut ui)
        .map_err(|error| ApplicationError::from_message(error.to_string()))?;
    println!(
        "{}",
        locale.render(&UiMessage::new("cli.link_trust_key_confirmed").arg("key_id", key_id))
    );
    Ok(())
}

struct LocalizedTerminalBindInteraction {
    locale: LocaleContext,
}

impl BindInteraction for LocalizedTerminalBindInteraction {
    fn show_device_code(&mut self, info: &BindDisplayInfo) {
        let mut err = io::stderr().lock();
        let _ = writeln!(err, "\n{}", self.locale.text("cli.link_bind_heading"));
        let _ = writeln!(
            err,
            "{}",
            self.locale.render(
                &UiMessage::new("cli.link_bind_url").arg("url", info.verification_uri.clone())
            )
        );
        let _ = writeln!(
            err,
            "{}",
            self.locale
                .render(&UiMessage::new("cli.link_bind_code").arg("code", info.user_code.clone()))
        );
        let _ = writeln!(
            err,
            "{}",
            self.locale.render(
                &UiMessage::new("cli.link_bind_qr_url").arg("url", info.qr_convenience_url.clone())
            )
        );
        let _ = writeln!(err, "\n{}", info.qr_terminal_art);
        let _ = writeln!(err, "{}", self.locale.text("cli.link_bind_waiting"));
    }

    fn confirm_sas(&mut self, prompt: &BindConfirmPrompt) -> Result<bool, ClientError> {
        let mut err = io::stderr().lock();
        let _ = writeln!(err, "\n{}", self.locale.text("cli.link_sas_heading"));
        let _ = writeln!(
            err,
            "{}",
            self.locale
                .render(&UiMessage::new("cli.link_sas_code").arg("sas", prompt.short_sas.clone()))
        );
        let _ = writeln!(
            err,
            "{}",
            self.locale.render(
                &UiMessage::new("cli.link_sas_level")
                    .arg("level", prompt.locked_assurance_level.as_str())
            )
        );
        if prompt.wire_claimed_level_mismatch {
            let _ = writeln!(err, "{}", self.locale.text("cli.link_sas_mismatch_warning"));
        }
        let _ = write!(err, "{}", self.locale.text("cli.link_sas_prompt"));
        let _ = err.flush();

        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        let answer = line.trim().to_ascii_lowercase();
        Ok(matches!(answer.as_str(), "y" | "yes"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;

    #[test]
    fn parse_action_accepts_help_flags_and_bind_options() {
        let locale = LocaleContext::new(Locale::English);
        assert!(matches!(
            parse_action(["--help".to_owned()], locale),
            Err(0)
        ));
        assert!(matches!(parse_action(["-h".to_owned()], locale), Err(0)));
        assert!(matches!(parse_action(["help".to_owned()], locale), Err(0)));
        assert!(matches!(parse_action(["bogus".to_owned()], locale), Err(2)));
        assert!(matches!(
            parse_action(["history".to_owned(), "on".to_owned()], locale),
            Ok(LinkAction::RemoteHistory { enabled: true })
        ));
        assert!(matches!(
            parse_action(["history".to_owned(), "off".to_owned()], locale),
            Ok(LinkAction::RemoteHistory { enabled: false })
        ));
        let parsed = parse_action(
            [
                "bind".to_owned(),
                "--machine-label".to_owned(),
                "my-mac".to_owned(),
                "--replace".to_owned(),
            ],
            locale,
        )
        .expect("bind args should parse");
        assert!(matches!(
            parsed,
            LinkAction::Bind {
                ref machine_label,
                replace: true,
                ..
            } if machine_label == "my-mac"
        ));
        assert!(matches!(
            parse_action(["memory".to_owned(), "on".to_owned()], locale),
            Ok(LinkAction::RemoteMemory { enabled: true })
        ));
        assert!(matches!(
            parse_action(["memory".to_owned(), "off".to_owned()], locale),
            Ok(LinkAction::RemoteMemory { enabled: false })
        ));
        assert!(matches!(
            parse_action(["memory".to_owned()], locale),
            Err(2)
        ));
    }
}
