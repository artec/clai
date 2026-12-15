//! 手机上的技能库。确认后的文本只进入待启用收件箱，不放进正在使用的目录，也不运行。
//! 个人技能文件只读；同名时拒绝覆盖。审阅后任一字节变化都要重新确认。

use super::super::TrustedProjectApplication;
use crate::private_fs::{write_text_atomic_in_dir, write_text_new_atomic_in_dir};
use crate::skills::SkillFiles;
use atlink_core::sha256_hex_lower;
use atlink_core::wire::ext::{
    LibraryScope, SKILL_COMMIT, SKILL_LIST, SKILL_REVIEW, SkillCommitRequest, SkillListRequest,
    SkillResourceFact, SkillReviewFacts, SkillReviewRequest, SkillSourceInput,
    reject_outbound_secrets, valid_resource_path,
};
use cap_std::{ambient_authority, fs::Dir};
use serde_json::{Value, json};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const DENIED: (i64, &str) = (403, "skill_denied");
const INVALID: (i64, &str) = (400, "invalid_skill");
const STALE: (i64, &str) = (409, "review_stale");
const KEPT: (i64, &str) = (409, "user_skill_kept");
const REDACTED: (i64, &str) = (409, "skill_redacted");
const MISSING: (i64, &str) = (404, "skill_not_found");
const FILE_LIMIT: usize = 80 * 1024;
const RESOURCE_LIMIT: usize = 256 * 1024;

impl TrustedProjectApplication {
    pub(crate) fn remote_skills(
        &self,
        live: bool,
        method: &str,
        request: &Value,
    ) -> Result<Value, (i64, &'static str)> {
        handle(
            self.host_storage.root(),
            self.project.root(),
            live,
            method,
            request,
        )
    }
}

pub(crate) fn handle(
    storage: &Path,
    project: &Path,
    live: bool,
    method: &str,
    request: &Value,
) -> Result<Value, (i64, &'static str)> {
    if !live {
        return Err(DENIED);
    }
    let value = match method {
        SKILL_LIST => list(storage, project, request)?,
        SKILL_REVIEW => review(storage, project, request)?,
        SKILL_COMMIT => with_lock(|| commit(storage, project, request))?,
        _ => return Err((-32601, "unsupported_capability")),
    };
    reject_outbound_secrets(&value).map_err(|_| REDACTED)?;
    Ok(value)
}

fn with_lock<T>(body: impl FnOnce() -> T) -> T {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
    body()
}

fn list(storage: &Path, project: &Path, request: &Value) -> Result<Value, (i64, &'static str)> {
    let parsed: SkillListRequest = serde_json::from_value(request.clone()).map_err(|_| INVALID)?;
    if !parsed.valid() {
        return Err(INVALID);
    }
    let user = layer_items(storage, true, "user")?;
    let project_items = layer_items(project, false, "project")?;
    let mut items = Vec::new();
    for item in user.iter().chain(project_items.iter()) {
        items.push(listed(item, &user, &project_items));
    }
    items.extend(inbox_items(storage, true, "user")?);
    items.extend(inbox_items(project, false, "project")?);
    Ok(json!({"projectId": parsed.project_id, "items": items}))
}

struct Listed {
    name: String,
    description: String,
    redacted: bool,
    scope: &'static str,
    live: bool,
}

fn layer_items(
    root: &Path,
    user: bool,
    scope: &'static str,
) -> Result<Vec<Listed>, (i64, &'static str)> {
    let rows = SkillFiles::names(root, user).map_err(|_| INVALID)?;
    let mut items = Vec::new();
    for row in rows {
        let name = row["name"].as_str().unwrap_or_default().to_owned();
        let (description, redacted) = scrub(row["description"].as_str().unwrap_or_default());
        items.push(Listed {
            name,
            description,
            redacted,
            scope,
            live: true,
        });
    }
    Ok(items)
}

fn listed(item: &Listed, user: &[Listed], project: &[Listed]) -> Value {
    let other = if item.scope == "user" { project } else { user };
    let same = other.iter().any(|row| row.name == item.name);
    let relation = match (item.scope, same) {
        ("user", false) => "inherited",
        ("user", true) => "shadowed",
        ("project", true) => "override",
        _ => "project",
    };
    json!({
        "name": item.name,
        "description": item.description,
        "descriptionRedacted": item.redacted,
        "scope": item.scope,
        "relation": relation,
        "enabled": item.live,
    })
}

fn inbox_items(
    root: &Path,
    user: bool,
    scope: &'static str,
) -> Result<Vec<Value>, (i64, &'static str)> {
    let mut items = Vec::new();
    for name in inbox_names(root, user)? {
        let Some(text) = inbox_text(root, user, &name)? else {
            continue;
        };
        let (description, redacted) = scrub(&front_description(&text).unwrap_or_default());
        items.push(json!({
            "name": name,
            "description": description,
            "descriptionRedacted": redacted,
            "scope": scope,
            "relation": "pending",
            "enabled": false,
        }));
    }
    Ok(items)
}

fn review(storage: &Path, project: &Path, request: &Value) -> Result<Value, (i64, &'static str)> {
    let parsed: SkillReviewRequest =
        serde_json::from_value(request.clone()).map_err(|_| INVALID)?;
    if !parsed.valid() {
        return Err(INVALID);
    }
    let card = card(
        storage,
        project,
        &parsed.project_id,
        &parsed.target_scope,
        &parsed.name,
        &parsed.source,
    )?;
    Ok(card.public)
}

fn commit(storage: &Path, project: &Path, request: &Value) -> Result<Value, (i64, &'static str)> {
    let parsed: SkillCommitRequest =
        serde_json::from_value(request.clone()).map_err(|_| INVALID)?;
    if !parsed.valid() {
        return Err(INVALID);
    }
    let card = card(
        storage,
        project,
        &parsed.project_id,
        &parsed.target_scope,
        &parsed.name,
        &parsed.source,
    )?;
    if card.digest != parsed.review_sha256 {
        return Err(STALE);
    }
    if !card.saveable {
        return Err(if card.kept { KEPT } else { REDACTED });
    }
    let before = fs_marker(storage, project, &parsed.name);
    publish(
        storage,
        project,
        parsed.target_scope,
        &parsed.name,
        &card.text,
        &card.inbox,
    )?;
    if fs_marker(storage, project, &parsed.name) != before {
        let _ = before;
    }
    Ok(json!({
        "saved": true,
        "enabled": false,
        "name": parsed.name,
        "targetScope": parsed.target_scope.as_str(),
        "placement": "pending",
    }))
}

struct Card {
    public: Value,
    text: String,
    digest: String,
    inbox: String,
    saveable: bool,
    kept: bool,
}

fn card(
    storage: &Path,
    project: &Path,
    project_id: &str,
    target: &LibraryScope,
    name: &str,
    source: &SkillSourceInput,
) -> Result<Card, (i64, &'static str)> {
    let loaded = load_source(storage, project, name, source)?;
    let (body, redacted) = scrub(&loaded.text);
    let user_live = revision(storage, true, name)?;
    let project_live = revision(project, false, name)?;
    let user_inbox = inbox_token(storage, true, name)?;
    let project_inbox = inbox_token(project, false, name)?;
    let kept = *target == LibraryScope::User && user_live != "missing";
    let saveable = !redacted && !kept;
    let inbox = match target {
        LibraryScope::User => user_inbox.clone(),
        LibraryScope::Project => project_inbox.clone(),
    };
    let facts = SkillReviewFacts {
        project_id: project_id.to_owned(),
        target_scope: *target,
        name: name.to_owned(),
        text_sha256: sha256_hex_lower(loaded.text.as_bytes()),
        resources: loaded.resources,
        user_live,
        project_live,
        user_inbox,
        project_inbox,
        saveable,
    };
    let digest = facts.sha256().ok_or(INVALID)?;
    let public = json!({
        "name": name,
        "targetScope": target.as_str(),
        "originLabel": loaded.origin,
        "description": scrub(&loaded.description).0,
        "body": body,
        "contentRedacted": redacted,
        "requiresExecution": loaded.requires_execution,
        "resources": loaded.public_resources,
        "userSkill": presence(&facts.user_live),
        "projectSkill": presence(&facts.project_live),
        "keepsUserSkill": true,
        "canSave": saveable,
        "enabled": false,
        "reviewSha256": digest,
    });
    Ok(Card {
        public,
        text: loaded.text,
        digest,
        inbox,
        saveable,
        kept,
    })
}

struct Loaded {
    text: String,
    description: String,
    origin: String,
    requires_execution: bool,
    resources: Vec<SkillResourceFact>,
    public_resources: Vec<Value>,
}

fn load_source(
    storage: &Path,
    project: &Path,
    name: &str,
    source: &SkillSourceInput,
) -> Result<Loaded, (i64, &'static str)> {
    match source {
        SkillSourceInput::Draft {
            description,
            body,
            origin_label,
        } => {
            let text = format!(
                "---\nname: {name}\ndescription: {description}\nrequires-execution: false\n---\n{body}"
            );
            if !accepts(&text, name) {
                return Err(INVALID);
            }
            Ok(Loaded {
                text,
                description: description.clone(),
                origin: origin_label.clone(),
                requires_execution: false,
                resources: Vec::new(),
                public_resources: Vec::new(),
            })
        }
        SkillSourceInput::Existing { scope } => {
            let root = if *scope == LibraryScope::User {
                storage
            } else {
                project
            };
            let value =
                SkillFiles::read(root, *scope == LibraryScope::User, name).map_err(|_| INVALID)?;
            let text = value["text"].as_str().ok_or(MISSING)?.to_owned();
            if value["revision"] == "missing" || text.is_empty() {
                return Err(MISSING);
            }
            let resources = resource_facts(&bundle_dir(root, *scope == LibraryScope::User, name))?;
            let public_resources = resources
                .iter()
                .map(|fact| json!({"path": fact.path, "bytes": fact.bytes}))
                .collect();
            Ok(Loaded {
                description: value["description"].as_str().unwrap_or_default().to_owned(),
                requires_execution: value["requires_execution"].as_bool().unwrap_or(false),
                origin: "这台电脑上已有的技能".into(),
                text,
                resources,
                public_resources,
            })
        }
    }
}

fn accepts(text: &str, name: &str) -> bool {
    let tmp = std::env::temp_dir().join(format!("clat-skill-check-{}", uuid::Uuid::new_v4()));
    let created = fs::create_dir_all(&tmp).is_ok();
    let ok = created && SkillFiles::save(&tmp, true, name, "missing", text).is_ok();
    if created {
        let _ = fs::remove_dir_all(&tmp);
    }
    ok
}

fn presence(revision: &str) -> &'static str {
    if revision == "missing" {
        "none"
    } else {
        "in_use"
    }
}

fn revision(root: &Path, user: bool, name: &str) -> Result<String, (i64, &'static str)> {
    let value = SkillFiles::read(root, user, name).map_err(|_| INVALID)?;
    Ok(value["revision"].as_str().unwrap_or("missing").to_owned())
}

fn publish(
    storage: &Path,
    project: &Path,
    scope: LibraryScope,
    name: &str,
    text: &str,
    expected: &str,
) -> Result<(), (i64, &'static str)> {
    let (root, user) = match scope {
        LibraryScope::User => (storage, true),
        LibraryScope::Project => (project, false),
    };
    if scope == LibraryScope::User && revision(storage, true, name)? != "missing" {
        return Err(KEPT);
    }
    let dir = ensure_inbox(root, user, name)?;
    if inbox_token(root, user, name)? != expected {
        return Err(STALE);
    }
    let ambient = Dir::open_ambient_dir(&dir, ambient_authority()).map_err(|_| INVALID)?;
    let wrote = if expected == "missing" {
        write_text_new_atomic_in_dir(&ambient, "SKILL.md", text)
    } else {
        write_text_atomic_in_dir(&ambient, "SKILL.md", text)
    };
    wrote.map_err(|_| STALE)
}

fn ensure_inbox(root: &Path, user: bool, name: &str) -> Result<PathBuf, (i64, &'static str)> {
    let parts: &[&str] = if user {
        &["skill-inbox", name]
    } else {
        &[".clat", "skill-inbox", name]
    };
    ensure_chain(root, parts)
}

fn ensure_chain(root: &Path, parts: &[&str]) -> Result<PathBuf, (i64, &'static str)> {
    if !is_real_dir(root) {
        return Err(INVALID);
    }
    let mut current = root.to_path_buf();
    for part in parts {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => return Err(INVALID),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(|_| INVALID)?;
            }
            Err(_) => return Err(INVALID),
        }
    }
    Ok(current)
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
}

fn inbox_token(root: &Path, user: bool, name: &str) -> Result<String, (i64, &'static str)> {
    let dir = inbox_dir(root, user, name);
    let skill = dir.join("SKILL.md");
    let Some(bytes) = read_regular(&skill, FILE_LIMIT)? else {
        return Ok("missing".into());
    };
    let mut lines = vec![sha256_hex_lower(&bytes)];
    for fact in resource_facts(&dir)? {
        lines.push(format!("{} {} {}", fact.path, fact.bytes, fact.sha256));
    }
    Ok(sha256_hex_lower(lines.join("\n").as_bytes()))
}

fn inbox_text(root: &Path, user: bool, name: &str) -> Result<Option<String>, (i64, &'static str)> {
    let bytes = read_regular(&inbox_dir(root, user, name).join("SKILL.md"), FILE_LIMIT)?;
    match bytes {
        None => Ok(None),
        Some(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| INVALID),
    }
}

fn inbox_names(root: &Path, user: bool) -> Result<Vec<String>, (i64, &'static str)> {
    let parent = if user {
        root.join("skill-inbox")
    } else {
        root.join(".clat").join("skill-inbox")
    };
    let mut names = Vec::new();
    if !parent.exists() {
        return Ok(names);
    }
    if !is_real_dir(&parent) {
        return Err(INVALID);
    }
    for entry in fs::read_dir(&parent).map_err(|_| INVALID)? {
        let entry = entry.map_err(|_| INVALID)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if atlink_core::wire::ext::valid_skill_name(&name) && is_real_dir(&entry.path()) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn inbox_dir(root: &Path, user: bool, name: &str) -> PathBuf {
    if user {
        root.join("skill-inbox").join(name)
    } else {
        root.join(".clat").join("skill-inbox").join(name)
    }
}

fn bundle_dir(root: &Path, user: bool, name: &str) -> PathBuf {
    if user {
        root.join("skills").join(name)
    } else {
        root.join(".clat").join("skills").join(name)
    }
}

fn resource_facts(bundle: &Path) -> Result<Vec<SkillResourceFact>, (i64, &'static str)> {
    let mut facts = Vec::new();
    if !bundle.exists() {
        return Ok(facts);
    }
    for folder in ["references", "scripts", "assets"] {
        let dir = bundle.join(folder);
        if !dir.exists() {
            continue;
        }
        if !is_real_dir(&dir) {
            return Err(INVALID);
        }
        collect_resources(&dir, folder, &mut facts)?;
    }
    if facts.len() > 32 {
        return Err(INVALID);
    }
    facts.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(facts)
}

fn collect_resources(
    dir: &Path,
    prefix: &str,
    facts: &mut Vec<SkillResourceFact>,
) -> Result<(), (i64, &'static str)> {
    for entry in fs::read_dir(dir).map_err(|_| INVALID)? {
        let entry = entry.map_err(|_| INVALID)?;
        let meta = fs::symlink_metadata(entry.path()).map_err(|_| INVALID)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(INVALID);
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{prefix}/{name}");
        if !valid_resource_path(&path) {
            return Err(INVALID);
        }
        let bytes = read_regular(&entry.path(), RESOURCE_LIMIT)?.ok_or(INVALID)?;
        facts.push(SkillResourceFact {
            path,
            sha256: sha256_hex_lower(&bytes),
            bytes: bytes.len() as u64,
        });
    }
    Ok(())
}

fn read_regular(path: &Path, limit: usize) -> Result<Option<Vec<u8>>, (i64, &'static str)> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(INVALID),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => Err(INVALID),
        Ok(meta) if meta.len() as usize > limit => Err(INVALID),
        Ok(_) => fs::read(path).map(Some).map_err(|_| INVALID),
    }
}

fn front_description(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        line.strip_prefix("description:")
            .map(|rest| rest.trim().to_owned())
    })
}

fn scrub(text: &str) -> (String, bool) {
    let secrets = crate::redact::redact_secrets(text);
    let hidden = hide_paths(&secrets);
    let redacted = hidden != text;
    (hidden, redacted)
}

fn hide_paths(input: &str) -> String {
    const MARKS: &[&str] = &[
        "/Users/",
        "/home/",
        "/private/",
        "/tmp/",
        "/var/",
        "C:/",
        "C:\\",
    ];
    let mut text = input.to_owned();
    for mark in MARKS {
        while let Some(start) = text.find(mark) {
            let end = text[start..]
                .find(char::is_whitespace)
                .map(|offset| start + offset)
                .unwrap_or(text.len());
            text.replace_range(start..end, "〔本机路径〕");
        }
    }
    text
}

fn fs_marker(storage: &Path, project: &Path, name: &str) -> String {
    let paths = [
        storage.join("skills").join(name).join("SKILL.md"),
        project
            .join(".clat")
            .join("skills")
            .join(name)
            .join("SKILL.md"),
    ];
    paths
        .iter()
        .map(|path| path.exists().to_string())
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::host_tests::fixture;

    fn draft(name: &str, body: &str) -> Value {
        json!({
            "projectId": "desk",
            "targetScope": "project",
            "name": name,
            "source": {
                "kind": "draft",
                "description": "写发布说明",
                "body": body,
                "originLabel": "你写下的做法"
            }
        })
    }

    #[test]
    fn review_does_not_write_and_save_stays_out_of_the_live_catalog() {
        let (root, mut host, project, _) = fixture("e-skill-save");
        let app = host.attach(project.clone()).unwrap();
        let guard = app.lock().unwrap();
        let request = draft("release-notes", "先列改动，再写验证。");
        let reviewed = guard.remote_skills(true, SKILL_REVIEW, &request).unwrap();
        assert_eq!(reviewed["canSave"], true);
        assert_eq!(reviewed["enabled"], false);
        assert_eq!(reviewed["keepsUserSkill"], true);
        assert!(!root.join("state/skill-inbox").exists());
        assert!(!root.join("first/.clat/skill-inbox").exists());
        let mut commit = request;
        commit["reviewSha256"] = reviewed["reviewSha256"].clone();
        let saved = guard.remote_skills(true, SKILL_COMMIT, &commit).unwrap();
        assert_eq!(saved["saved"], true);
        assert_eq!(saved["enabled"], false);
        let inbox = root
            .join("state/skill-inbox/release-notes/SKILL.md")
            .exists()
            || root
                .join("first/.clat/skill-inbox/release-notes/SKILL.md")
                .exists();
        assert!(inbox, "待启用副本应该写在收件箱");
        assert!(!root.join("state/skills/release-notes/SKILL.md").exists());
        assert!(
            !root
                .join("first/.clat/skills/release-notes/SKILL.md")
                .exists()
        );
        let listed = guard
            .remote_skills(true, SKILL_LIST, &json!({"projectId":"desk"}))
            .unwrap();
        let pending = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["name"] == "release-notes")
            .unwrap();
        assert_eq!(pending["enabled"], false);
        assert_eq!(pending["relation"], "pending");
        drop(guard);
        drop(app);
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }

    #[test]
    fn closed_connection_and_other_project_do_not_return_the_body() {
        let (root, host, _first, _second) = fixture("e-skill-isolate");
        let storage = root.join("state");
        let alpha = root.join("alpha");
        let beta = root.join("beta");
        fs::create_dir_all(&alpha).unwrap();
        fs::create_dir_all(&beta).unwrap();
        let marker = "beta-only-marker";
        let mut request = draft("notes", "正文");
        request["source"]["description"] = json!(marker);
        let reviewed = handle(&storage, &beta, true, SKILL_REVIEW, &request).unwrap();
        let mut commit = request;
        commit["reviewSha256"] = reviewed["reviewSha256"].clone();
        handle(&storage, &beta, true, SKILL_COMMIT, &commit).unwrap();
        let denied = handle(
            &storage,
            &alpha,
            false,
            SKILL_LIST,
            &json!({"projectId":"desk"}),
        );
        assert!(denied.is_err());
        let listed = handle(
            &storage,
            &alpha,
            true,
            SKILL_LIST,
            &json!({"projectId":"desk"}),
        )
        .unwrap();
        assert!(!listed.to_string().contains(marker));
        let beta_list = handle(
            &storage,
            &beta,
            true,
            SKILL_LIST,
            &json!({"projectId":"desk"}),
        )
        .unwrap();
        assert!(beta_list.to_string().contains(marker));
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }

    #[test]
    fn user_skill_is_kept_and_a_changed_resource_requires_another_review() {
        let (root, mut host, project, _) = fixture("e-skill-conflict");
        let app = host.attach(project).unwrap();
        let guard = app.lock().unwrap();
        let user_text = "---\nname: shared-notes\ndescription: 所有项目都能用\nrequires-execution: false\n---\n保持原文。\n";
        guard
            .skill_manage_save("user", "shared-notes", "missing", user_text)
            .unwrap();
        let mut user_commit = json!({
            "projectId": "desk",
            "targetScope": "user",
            "name": "shared-notes",
            "source": {"kind":"existing","scope":"user"}
        });
        let reviewed = guard
            .remote_skills(true, SKILL_REVIEW, &user_commit)
            .unwrap();
        assert_eq!(reviewed["canSave"], false);
        assert_eq!(reviewed["userSkill"], "in_use");
        user_commit["reviewSha256"] = reviewed["reviewSha256"].clone();
        assert_eq!(
            guard
                .remote_skills(true, SKILL_COMMIT, &user_commit)
                .unwrap_err(),
            KEPT
        );
        let bundle = root.join("first/.clat/skills/local-notes");
        fs::create_dir_all(bundle.join("references")).unwrap();
        let text = "---\nname: local-notes\ndescription: 项目技能\nrequires-execution: false\n---\n看 references/guide.md。\n";
        fs::create_dir_all(root.join("first/.clat/skills")).unwrap();
        guard
            .skill_manage_save("project", "local-notes", "missing", text)
            .unwrap();
        fs::write(bundle.join("references/guide.md"), "版本一").unwrap();
        let mut existing = json!({
            "projectId": "desk",
            "targetScope": "project",
            "name": "local-notes",
            "source": {"kind":"existing","scope":"project"}
        });
        let reviewed = guard.remote_skills(true, SKILL_REVIEW, &existing).unwrap();
        assert_eq!(reviewed["resources"][0]["path"], "references/guide.md");
        fs::write(bundle.join("references/guide.md"), "版本二").unwrap();
        existing["reviewSha256"] = reviewed["reviewSha256"].clone();
        assert_eq!(
            guard
                .remote_skills(true, SKILL_COMMIT, &existing)
                .unwrap_err(),
            STALE
        );
        assert!(!root.join("first/.clat/skill-inbox/local-notes").exists());
        drop(guard);
        drop(app);
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }

    #[test]
    fn two_confirms_let_only_one_write() {
        let (root, host, _first, _second) = fixture("e-skill-race");
        let storage = root.join("state");
        let project = root.join("first");
        let request = draft("race-notes", "同一份做法。");
        let reviewed = handle(&storage, &project, true, SKILL_REVIEW, &request).unwrap();
        let mut commit = request;
        commit["reviewSha256"] = reviewed["reviewSha256"].clone();
        let left = commit.clone();
        let right = commit;
        let (s1, p1) = (storage.clone(), project.clone());
        let (s2, p2) = (storage.clone(), project.clone());
        let first = std::thread::spawn(move || handle(&s1, &p1, true, SKILL_COMMIT, &left));
        let second = std::thread::spawn(move || handle(&s2, &p2, true, SKILL_COMMIT, &right));
        let wins = [
            first.join().unwrap().is_ok(),
            second.join().unwrap().is_ok(),
        ]
        .into_iter()
        .filter(|ok| *ok)
        .count();
        assert_eq!(wins, 1);
        assert!(!root.join("state/skills/race-notes").exists());
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }

    #[test]
    fn secret_text_is_not_echoed_or_saved() {
        let (root, mut host, project, _) = fixture("e-skill-secret");
        let app = host.attach(project).unwrap();
        let guard = app.lock().unwrap();
        let request = draft("quiet", "令牌 sk-abcdefghijklmnopqrstuvwxyz");
        let reviewed = guard.remote_skills(true, SKILL_REVIEW, &request).unwrap();
        assert_eq!(reviewed["canSave"], false);
        assert_eq!(reviewed["contentRedacted"], true);
        assert!(
            !reviewed
                .to_string()
                .contains("sk-abcdefghijklmnopqrstuvwxyz")
        );
        let mut commit = request;
        commit["reviewSha256"] = reviewed["reviewSha256"].clone();
        assert_eq!(
            guard
                .remote_skills(true, SKILL_COMMIT, &commit)
                .unwrap_err(),
            REDACTED
        );
        assert!(!root.join("state/skill-inbox").exists());
        assert!(!root.join("first/.clat/skill-inbox").exists());
        drop(guard);
        drop(app);
        drop(host);
        crate::test_support::cleanup_tree(&root);
    }
}
