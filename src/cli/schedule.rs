use clat::client_ports::{
    host::HostClient,
    presentation::{LocaleContext, UiMessage},
    schedules::parse_schedule_command,
};
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
pub(super) fn run(args: impl Iterator<Item = String>, locale: LocaleContext) -> ExitCode {
    let args = args.collect::<Vec<_>>();
    if matches!(
        args.first().map(String::as_str),
        Some("publish" | "unpublish")
    ) {
        return match publication(&args, locale) {
            Ok(message) => {
                eprintln!("{}", locale.text(message));
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    let request = match parse_schedule_command(&args.join(" ")) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("{}", locale.render(&message));
            return ExitCode::from(2);
        }
    };
    let result = HostClient::connect_current_project(2691, locale).and_then(|client| {
        client
            .call_with_receipt(request.method(), &request.params())
            .map_err(|e| locale.render(&e.presentation_or_fallback()))
    });
    match result {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );
            ExitCode::SUCCESS
        }
        Err(detail) => {
            eprintln!(
                "{}",
                locale.render(&UiMessage::new("common.error").arg("detail", detail))
            );
            ExitCode::FAILURE
        }
    }
}

fn publication_options(args: &[String]) -> Option<Value> {
    let id = args.get(1)?;
    if id.starts_with('-') || id.is_empty() {
        return None;
    }
    let mut mode = None;
    let mut followup = false;
    let mut flags = args[2..].iter();
    while let Some(option) = flags.next() {
        match option.as_str() {
            "--allow-followup" if !followup => followup = true,
            "--mode" if mode.is_none() => {
                mode = Some(match flags.next()?.as_str() {
                    "status-only" => "status_only",
                    "with-body" => "with_body",
                    _ => return None,
                })
            }
            _ => return None,
        }
    }
    let mode = mode.unwrap_or("status_only");
    if followup && mode != "with_body" {
        return None;
    }
    Some(json!({"id":id,"mode":mode,"allow_followup":followup}))
}

fn publication(args: &[String], locale: LocaleContext) -> Result<&'static str, String> {
    let help = || locale.text("schedule.publication_help").to_owned();
    let stop = args[0] == "unpublish";
    let mut params = if stop {
        if args.len() != 2 || args[1].starts_with('-') {
            return Err(help());
        }
        json!({"id":args[1]})
    } else {
        publication_options(args).ok_or_else(help)?
    };
    let client = HostClient::connect_current_project(2691, locale)?;
    let call = |method: &str, p: &Value| {
        client
            .call_with_receipt(method, p)
            .map_err(|e| locale.render(&e.presentation_or_fallback()))
    };
    if stop {
        call("schedule.unpublish", &params)?;
        return Ok("schedule.publication_stopped");
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Err(locale.text("cli.terminal_required").to_owned());
    }
    let preview = call("schedule.publication_target", &params)?;
    let target = &preview["recipient"];
    let mode = match (params["mode"].as_str(), params["allow_followup"].as_bool()) {
        (Some("with_body"), Some(true)) => "schedule.publication_followup",
        (Some("with_body"), _) => "schedule.publication_body",
        _ => "schedule.publication_status",
    };
    let field = |s: &Value| {
        s.as_str()
            .unwrap_or_default()
            .chars()
            .filter(|c| {
                !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
            })
            .collect::<String>()
    };
    let msg = UiMessage::new("schedule.publication_confirm")
        .arg("title", field(&preview["title"]))
        .arg("project", field(&preview["project"]))
        .arg("account", field(&target["ownerAccountLabel"]))
        .arg("hub", field(&target["hubUrl"]))
        .arg("agent", field(&target["agentId"]))
        .arg("user", field(&target["hubUserId"]))
        .arg("mode", locale.text(mode))
        .arg("revision", preview["revision"].clone());
    eprint!("{} ", locale.render(&msg));
    std::io::stderr().flush().map_err(|e| e.to_string())?;
    let mut answer = String::new();
    std::io::stdin()
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    if !matches!(answer.trim(), "y" | "Y" | "yes") {
        return Ok("schedule.publication_cancelled");
    }
    params["confirmation"] = preview["confirmation"].clone();
    call("schedule.publish", &params)?;
    Ok("schedule.publication_started")
}
#[test]
fn publication_options_are_explicit_and_strict() {
    let parse =
        |s: &str| publication_options(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
    assert_eq!(parse("publish x").unwrap()["mode"], "status_only");
    assert_eq!(
        parse("publish x --allow-followup --mode with-body").unwrap()["allow_followup"],
        true
    );
    for s in [
        "publish",
        "publish x --allow-followup",
        "publish x --mode with-body --mode status-only",
        "publish x --yes",
        "publish x --mode body",
    ] {
        assert!(parse(s).is_none());
    }
}
