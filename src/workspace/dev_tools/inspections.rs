use super::{job, node_tool};
use crate::{
    lsp::{Position, Span},
    project::Project,
    runner::RunConfig,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::workspace) enum Inspector {
    Cargo,
    Pyright,
    Eslint,
}

pub(super) struct Finding {
    pub path: PathBuf,
    pub range: Span,
    pub message: String,
    pub severity: &'static str,
    pub tool: &'static str,
    pub rule: String,
}

impl Inspector {
    pub(in crate::workspace) const ALL: [Self; 3] = [Self::Cargo, Self::Pyright, Self::Eslint];
    pub(super) fn commands(project: &Project) -> Vec<(Self, RunConfig)> {
        let root = &project.root;
        let mut commands = Vec::new();
        if root.join("Cargo.toml").is_file() {
            commands.push((
                Self::Cargo,
                job(
                    "Cargo check",
                    "cargo",
                    &[
                        "check",
                        "--workspace",
                        "--all-targets",
                        "--message-format=json",
                    ],
                ),
            ));
        }
        if project.python.applies_to(root) {
            let mut config = job("Pyright", "pyright", &["--outputjson"]);
            if let Some(interpreter) = project.python.selected() {
                config.args.extend([
                    "--pythonpath".into(),
                    interpreter.to_string_lossy().into_owned(),
                ]);
            }
            commands.push((Self::Pyright, config));
        }
        if root.join("package.json").is_file() {
            commands.push((
                Self::Eslint,
                job(
                    "ESLint",
                    &node_tool(root, root, "eslint"),
                    &[".", "--format", "json"],
                ),
            ));
        }
        commands
    }

    pub(super) fn parse(self, root: &Path, output: &str) -> Result<Vec<Finding>, String> {
        let mut findings = Vec::new();
        match self {
            Self::Cargo => {
                for line in output.lines().take(100_000) {
                    if let Ok(value) = serde_json::from_str::<Value>(line)
                        && value["reason"] == "compiler-message"
                    {
                        let message = &value["message"];
                        for location in
                            array(&message["spans"]).filter(|span| span["is_primary"] == true)
                        {
                            finding(
                                &mut findings,
                                self,
                                root,
                                &location["file_name"],
                                range(
                                    location["line_start"].as_u64(),
                                    location["column_start"].as_u64(),
                                    true,
                                ),
                                (&message["message"], &message["code"]["code"]),
                                message["level"].as_str().unwrap_or_default(),
                            );
                        }
                    }
                }
            }
            Self::Pyright => {
                let report: Value =
                    serde_json::from_str(output).map_err(|error| error.to_string())?;
                for diagnostic in array(&report["generalDiagnostics"]) {
                    let start = &diagnostic["range"]["start"];
                    let span =
                        serde_json::from_value(diagnostic["range"].clone()).unwrap_or_else(|_| {
                            range(start["line"].as_u64(), start["character"].as_u64(), false)
                        });
                    finding(
                        &mut findings,
                        self,
                        root,
                        &diagnostic["file"],
                        span,
                        (&diagnostic["message"], &diagnostic["rule"]),
                        diagnostic["severity"].as_str().unwrap_or_default(),
                    );
                }
            }
            Self::Eslint => {
                let report: Value =
                    serde_json::from_str(output).map_err(|error| error.to_string())?;
                for file in array(&report) {
                    for message in array(&file["messages"]) {
                        let level = if message["severity"] == 2 {
                            "error"
                        } else {
                            "warning"
                        };
                        finding(
                            &mut findings,
                            self,
                            root,
                            &file["filePath"],
                            range(message["line"].as_u64(), message["column"].as_u64(), true),
                            (&message["message"], &message["ruleId"]),
                            level,
                        );
                    }
                }
            }
        }
        findings.sort_by(|first, second| {
            let first_key = (
                &first.path,
                first.range.start.line,
                first.range.start.character,
                first.severity,
                &first.message,
            );
            let second_key = (
                &second.path,
                second.range.start.line,
                second.range.start.character,
                second.severity,
                &second.message,
            );
            first_key.cmp(&second_key)
        });
        findings.dedup_by(|first, second| {
            first.path == second.path
                && first.range == second.range
                && first.severity == second.severity
                && first.message == second.message
        });
        Ok(findings)
    }

    pub(in crate::workspace) fn name(self) -> &'static str {
        match self {
            Self::Cargo => "Cargo",
            Self::Pyright => "Pyright",
            Self::Eslint => "ESLint",
        }
    }
}

fn array(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn range(line: Option<u64>, character: Option<u64>, one_based: bool) -> Span {
    let adjust = |value: Option<u64>| {
        value
            .unwrap_or_default()
            .saturating_sub(u64::from(one_based))
            .min(u64::from(u32::MAX)) as u32
    };
    let start = Position {
        line: adjust(line),
        character: adjust(character),
    };
    Span { start, end: start }
}

fn finding(
    findings: &mut Vec<Finding>,
    tool: Inspector,
    root: &Path,
    file: &Value,
    range: Span,
    (message, code): (&Value, &Value),
    level: &str,
) {
    if findings.len() >= 5000 {
        return;
    }
    let (Some(file), Some(message)) = (file.as_str(), message.as_str()) else {
        return;
    };
    let path = root.join(file);
    if !path.starts_with(root)
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return;
    }
    let severity = match level {
        "error" => "Error",
        "warning" => "Warning",
        _ => "Info",
    };
    findings.push(Finding {
        path,
        range,
        message: message.chars().take(4096).collect(),
        severity,
        tool: tool.name(),
        rule: code.as_str().map_or_else(
            || tool.name().to_owned(),
            |id| format!("{} · {id}", tool.name()),
        ),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_findings_have_navigable_positions_and_reject_outside_paths() {
        let root = Path::new("/project");
        let report = r#"[{"filePath":"/project/src/a.ts","messages":[{"line":3,"column":2,"severity":2,"message":"Missing name"}]},{"filePath":"/other/file.ts","messages":[{"severity":2,"message":"Outside"}]}]"#;
        let findings = Inspector::Eslint.parse(root, report).unwrap();
        assert_eq!(findings.len(), 1);
        assert_eq!(
            findings[0].range.start,
            Position {
                line: 2,
                character: 1
            }
        );
    }
}
