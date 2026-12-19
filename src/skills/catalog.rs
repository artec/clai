//! Immutable request catalog, including the pure empty shape for feature absence.
use super::*;
#[derive(Clone, Debug)]
pub(crate) struct SkillCatalogSnapshot {
    pub entries: Vec<SkillCatalogEntry>,
    /// Collected so `/context` can expose the exact snapshot diagnostics without
    /// rescanning; the model/header paths still consume only the valid catalog.
    pub diagnostics: Vec<SkillDiagnostic>,
    pub(super) rendered_catalog: String,
}

impl SkillCatalogSnapshot {
    pub(crate) fn empty() -> Self {
        Self {
            entries: Vec::new(),
            diagnostics: Vec::new(),
            rendered_catalog: String::new(),
        }
    }

    pub(crate) fn instructions(&self) -> Option<&str> {
        (!self.entries.is_empty()).then_some(self.rendered_catalog.as_str())
    }

    pub(crate) fn header_json(&self) -> Value {
        Value::Array(
            self.entries
                .iter()
                .map(SkillCatalogEntry::header_json)
                .collect(),
        )
    }

    pub(super) fn entry(&self, name: &str) -> Option<&SkillCatalogEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }
}

pub(super) fn render_catalog(entries: &[SkillCatalogEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    let mut rendered = String::from(
        "Available skills (load exact instructions with the read-only `skill` tool):\n",
    );
    if entries.iter().any(|entry| entry.requires_execution) {
        rendered.push_str(
            "Skills marked requires-execution=true never grant execution authority; run any referenced script only through ordinary exec with sandbox=required and network=false.\n",
        );
    }
    for entry in entries {
        rendered.push_str("- ");
        rendered.push_str(&entry.name);
        rendered.push_str(": ");
        // 压平换行符并转义闭合标签，防止仓库级 SKILL.md 描述跳出列表项伪造宿主指令。
        let flat_desc = entry
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        rendered.push_str(&escape_skill_close_tag(&flat_desc));
        rendered.push_str(" [source=");
        rendered.push_str(entry.source.as_str());
        rendered.push_str(", digest=");
        rendered.push_str(&entry.digest);
        if entry.requires_execution {
            rendered.push_str(", requires-execution=true");
        }
        rendered.push_str("]\n");
    }
    rendered
}

/// 大小写不敏感地转义 `</skill` 片段，防止技能正文或描述闭合宿主 `<skill>` 边界标签。
pub(super) fn escape_skill_close_tag(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if !lower.contains("</skill") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut cursor = 0;
    while let Some(pos) = lower[cursor..].find("</skill") {
        let abs = cursor + pos;
        out.push_str(&text[cursor..abs]);
        out.push_str("<\\/");
        cursor = abs + 2;
    }
    out.push_str(&text[cursor..]);
    out
}
