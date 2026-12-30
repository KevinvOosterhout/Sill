use super::{
    repository::{Result, display_text, path_from_git},
    workflows::{Cancellation, execute_with_output_limit},
};
use crate::tool_window::{list_row, row_text};
use eframe::egui::{self, Color32, RichText, Stroke, pos2};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::Path,
};

pub(super) mod details;

const PAGE_SIZE: usize = 200;
pub(super) const MAX_COMMITS: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Scope {
    pub branch: Option<Branch>,
    pub compare_with_current: bool,
    pub limit: usize,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            branch: None,
            compare_with_current: false,
            limit: PAGE_SIZE,
        }
    }
}

impl Scope {
    pub fn load_older(&mut self) {
        self.limit = (self.limit + PAGE_SIZE).min(MAX_COMMITS);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Branch {
    reference: OsString,
    pub label: String,
    pub remote: bool,
}
impl Branch {
    pub fn reference(&self) -> Option<&str> {
        self.reference.to_str()
    }
}
const LANE_WIDTH: f32 = 14.0;
const ROW_HEIGHT: f32 = 26.0;
const COLORS: [Color32; 7] = [
    Color32::from_rgb(73, 145, 231),
    Color32::from_rgb(50, 158, 111),
    Color32::from_rgb(175, 114, 223),
    Color32::from_rgb(211, 129, 55),
    Color32::from_rgb(210, 93, 142),
    Color32::from_rgb(55, 153, 166),
    Color32::from_rgb(158, 153, 58),
];

pub(super) struct Log {
    pub rows: Vec<Row>,
    width: usize,
    pub branches: Vec<Branch>,
    pub has_older: bool,
}

pub(super) struct Row {
    pub id: String,
    short: String,
    refs: String,
    pub subject: String,
    author: String,
    date: String,
    search: String,
    node: usize,
    color: usize,
    incoming: bool,
    continues: bool,
    links: Vec<Link>,
}

struct Link {
    from: usize,
    to: usize,
    color: usize,
    from_commit: bool,
}

struct Commit {
    id: String,
    parents: Vec<String>,
    short: String,
    refs: String,
    subject: String,
    author: String,
    date: String,
}

pub(super) fn load(root: &Path, scope: &Scope, cancel: &Cancellation) -> Result<Log> {
    let mut refs = super::repository::command(root);
    refs.args([
        "for-each-ref",
        "--format=%(refname)%00%(symref)",
        "refs/heads",
        "refs/remotes",
    ]);
    let refs = execute_with_output_limit(refs, cancel, 512 * 1024)?;
    let branches = refs
        .split(|&byte| byte == b'\n')
        .filter_map(|line| {
            let split = line.iter().position(|&byte| byte == 0)?;
            let (reference, symref) = line.split_at(split);
            if symref.len() != 1 {
                return None;
            }
            let remote = reference.starts_with(b"refs/remotes/");
            let label = reference
                .strip_prefix(b"refs/heads/")
                .or_else(|| reference.strip_prefix(b"refs/remotes/"))?;
            Some(path_from_git(reference).map(|name| Branch {
                reference: name.into_os_string(),
                label: display_text(label),
                remote,
            }))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut git = super::repository::command(root);
    git.args([
        "log",
        "--topo-order",
        "--single-worktree",
        "--decorate=short",
        "--no-show-signature",
        "--no-notes",
        "--no-color",
        "-z",
        "--format=%H%x00%P%x00%h%x00%D%x00%s%x00%an%x00%as",
    ])
    .arg(format!("--max-count={}", scope.limit + 1));
    if let Some(branch) = &scope.branch {
        if !branches.contains(branch) {
            return Err(
                "This branch is no longer available. Choose another branch or All branches.".into(),
            );
        }
        if scope.compare_with_current {
            git.arg("^HEAD");
        }
        git.arg("--end-of-options").arg(&branch.reference);
    } else {
        git.args([
            "--exclude=refs/stash",
            "--exclude=refs/sill/pull/*",
            "--all",
        ]);
    }
    git.arg("--");
    let bytes = execute_with_output_limit(git, cancel, 2 * 1024 * 1024)?;
    let records: Vec<_> = if bytes.is_empty() {
        Vec::new()
    } else {
        bytes
            .strip_suffix(&[0])
            .ok_or("The Git log output exceeded the read limit.")?
            .split(|&byte| byte == 0)
            .collect()
    };
    let mut commits = Vec::new();
    for record in records.chunks(7) {
        let [id, parents, short, refs, subject, author, date] = record else {
            return Err("The Git log output was incomplete. Refresh to retry.".into());
        };
        let id = String::from_utf8_lossy(id);
        if !matches!(id.len(), 40 | 64) || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Git returned an invalid commit ID.".into());
        }
        commits.push(Commit {
            id: id.into_owned(),
            parents: String::from_utf8_lossy(parents)
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
            short: display_text(short),
            refs: display_text(refs),
            subject: display_text(subject),
            author: display_text(author),
            date: display_text(date),
        });
    }
    let mut log = layout(commits, scope.limit);
    log.branches = branches;
    Ok(log)
}

fn layout(mut commits: Vec<Commit>, limit: usize) -> Log {
    let has_older = commits.len() > limit;
    commits.truncate(limit);
    // Lanes carry the next commit expected on each line. Keep the first parent
    // in the current lane and connect other parents to new or existing lanes.
    let visible: HashSet<_> = commits.iter().map(|commit| commit.id.as_str()).collect();
    let mut lanes: Vec<(&str, usize)> = Vec::new();
    let mut next_color = 0;
    let mut new_color = || {
        let color = next_color % COLORS.len();
        next_color += 1;
        color
    };
    let mut rows = Vec::with_capacity(commits.len());
    let mut width = 1;
    for commit in &commits {
        let active = lanes.iter().position(|(id, _)| *id == commit.id);
        let node = active.unwrap_or(lanes.len());
        let color = active.map_or_else(&mut new_color, |index| lanes[index].1);
        let mut below = lanes.clone();
        if active.is_some() {
            below.remove(node);
        }
        let mut carried: HashSet<_> = below.iter().map(|(id, _)| *id).collect();
        let mut inserted = 0;
        for (index, parent) in commit.parents.iter().enumerate() {
            if visible.contains(parent.as_str()) && carried.insert(parent.as_str()) {
                below.insert(
                    node + inserted,
                    (parent, if index == 0 { color } else { new_color() }),
                );
                inserted += 1;
            }
        }
        let previous: HashMap<_, _> = lanes
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (*id, index))
            .collect();
        let parents: HashSet<_> = commit.parents.iter().map(String::as_str).collect();
        let links = below
            .iter()
            .enumerate()
            .flat_map(|(to, &(id, lane_color))| {
                let carried = previous.get(id).copied().map(|from| Link {
                    from,
                    to,
                    color: lane_color,
                    from_commit: false,
                });
                let parent = parents.contains(id).then_some(Link {
                    from: node,
                    to,
                    color: lane_color,
                    from_commit: true,
                });
                carried.into_iter().chain(parent)
            })
            .collect();
        width = width.max(node + 1).max(below.len());
        rows.push(Row {
            id: commit.id.clone(),
            short: commit.short.clone(),
            refs: commit.refs.clone(),
            subject: commit.subject.clone(),
            author: commit.author.clone(),
            date: commit.date.clone(),
            search: format!(
                "{}\n{}\n{}\n{}\n{}",
                commit.id, commit.subject, commit.refs, commit.author, commit.date
            )
            .to_lowercase(),
            node,
            color,
            incoming: active.is_some(),
            continues: commit
                .parents
                .iter()
                .any(|parent| !visible.contains(parent.as_str())),
            links,
        });
        lanes = below;
    }
    Log {
        rows,
        width,
        branches: Vec::new(),
        has_older,
    }
}

pub(super) struct ListView<'a> {
    pub salt: &'a str,
    pub selected: Option<&'a str>,
    pub jump: Option<usize>,
    pub search: &'a str,
}

impl Log {
    pub fn ui(&self, ui: &mut egui::Ui, view: ListView<'_>, height: f32) -> Option<String> {
        self.ui_with_context(ui, view, height, |_, _| {})
    }

    pub fn ui_with_context(
        &self,
        ui: &mut egui::Ui,
        view: ListView<'_>,
        height: f32,
        mut row_context: impl FnMut(&egui::Response, &str),
    ) -> Option<String> {
        if self.rows.is_empty() {
            ui.weak("This repository has no commits.");
            return None;
        }
        let mut next = None;
        let width = self.width as f32 * LANE_WIDTH + 8.0;
        let row_width = ui.available_width().max(width + 150.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut scroll = egui::ScrollArea::both()
                .id_salt(view.salt)
                .max_height(height);
            if let Some(index) = view.jump {
                scroll = scroll.vertical_scroll_offset(index as f32 * ROW_HEIGHT);
            }
            scroll.show_rows(ui, ROW_HEIGHT, self.rows.len(), |ui, range| {
                ui.set_min_width(row_width);
                for row in &self.rows[range] {
                    let response = list_row(
                        ui,
                        &row.id,
                        ROW_HEIGHT,
                        view.selected == Some(row.id.as_str()),
                        false,
                        || format!("{}, {}, {}", row.subject(), row.author, row.date),
                    );
                    if !ui.is_rect_visible(response.rect) {
                        continue;
                    }
                    row.draw(ui, response.rect, view.selected == Some(row.id.as_str()));
                    row.draw_text(ui, response.rect, width, view.search);
                    let response = response.on_hover_text(format!(
                        "{}\n{} · {} · {}\n{}",
                        row.subject(),
                        row.short,
                        row.author,
                        row.date,
                        row.refs
                    ));
                    if response.clicked() || response.secondary_clicked() {
                        next = Some(row.id.clone());
                    }
                    row_context(&response, &row.id);
                }
            });
        });
        next
    }
}

impl Row {
    pub fn matches(&self, query: &str) -> bool {
        self.search.contains(query)
    }

    fn subject(&self) -> &str {
        if self.subject.is_empty() {
            "(No subject)"
        } else {
            &self.subject
        }
    }

    fn draw_text(&self, ui: &egui::Ui, rect: egui::Rect, lanes: f32, search: &str) {
        let left = rect.left() + lanes + 4.0;
        let mut right = rect.right() - 6.0;
        let y = rect.center().y;
        let weak = ui.visuals().weak_text_color();
        if right - left >= 350.0 {
            row_text(
                ui,
                rect,
                right - 70.0..=right,
                y,
                RichText::new(&self.date).small().color(weak),
                egui::Align::Max,
            );
            right -= 82.0;
            row_text(
                ui,
                rect,
                right - 88.0..=right,
                y,
                RichText::new(&self.author).small().color(weak),
                egui::Align::Min,
            );
            right -= 94.0;
        }
        let colors = crate::theme::colors(ui.ctx());
        if !self.refs.is_empty() {
            let ref_width = ((right - left) * 0.41).min(130.0);
            let ref_left = right - ref_width;
            let color = if self.refs.starts_with("HEAD") {
                colors.warning
            } else {
                colors.accent
            };
            row_text(
                ui,
                rect,
                ref_left..=right,
                y,
                RichText::new(&self.refs).small().color(color),
                egui::Align::Min,
            );
            right = ref_left - 8.0;
        }
        let matched = !search.is_empty() && self.matches(search);
        let subject = RichText::new(self.subject());
        let subject = if matched {
            subject.color(colors.warning).strong()
        } else {
            subject
        };
        row_text(ui, rect, left..=right, y, subject, egui::Align::Min);
    }

    fn draw(&self, ui: &egui::Ui, rect: egui::Rect, selected: bool) {
        let x = |lane| rect.left() + 8.0 + lane as f32 * LANE_WIDTH;
        let center = rect.center().y;
        let node = pos2(x(self.node), center);
        let painter = ui.painter();
        for link in &self.links {
            let from_y = if link.from_commit { center } else { rect.top() };
            let start = pos2(x(link.from), from_y);
            let end = pos2(x(link.to), rect.bottom());
            let stroke = Stroke::new(1.7_f32, COLORS[link.color]);
            if link.from == link.to {
                painter.line_segment([start, end], stroke);
            } else {
                let mid = (from_y + rect.bottom()) / 2.;
                painter.add(egui::epaint::CubicBezierShape::from_points_stroke(
                    [start, pos2(start.x, mid), pos2(end.x, mid), end],
                    false,
                    Color32::TRANSPARENT,
                    stroke,
                ));
            }
        }
        let color = COLORS[self.color];
        if self.incoming {
            painter.line_segment(
                [pos2(node.x, rect.top()), node],
                Stroke::new(1.7_f32, color),
            );
        }
        if self.continues {
            painter.line_segment(
                [node, pos2(node.x, center + 7.0)],
                Stroke::new(1.7_f32, color),
            );
            painter.circle_filled(pos2(node.x, rect.bottom() - 2.0), 1.0, color);
        }
        painter.circle_filled(node, 4.0, color);
        if selected {
            painter.circle_stroke(
                node,
                6.,
                Stroke::new(1.5_f32, ui.visuals().strong_text_color()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_loads_older_commits_and_caps_the_graph() -> std::io::Result<()> {
        use std::{io::Write, process::Stdio, time::Instant};

        let directory = tempfile::tempdir()?;
        let root = directory.path();
        assert!(
            super::super::repository::command(root)
                .args(["init", "-q", "-b", "main"])
                .status()?
                .success()
        );
        let mut import = super::super::repository::command(root)
            .args(["fast-import", "--quiet"])
            .stdin(Stdio::piped())
            .spawn()?;
        {
            let input = import.stdin.as_mut().expect("piped import");
            for index in 0..MAX_COMMITS + 5 {
                writeln!(input, "commit refs/heads/main")?;
                writeln!(
                    input,
                    "committer Sill Test <sill@example.invalid> {} +0000",
                    1_700_000_000 + index
                )?;
                let message = format!("Commit {index}");
                writeln!(input, "data {}\n{message}\n", message.len())?;
            }
        }
        assert!(import.wait()?.success());

        let cancel = Cancellation::default();
        let mut scope = Scope::default();
        let start = Instant::now();
        let initial = load(root, &scope, &cancel).unwrap();
        let initial_time = start.elapsed();
        assert_eq!(initial.rows.len(), PAGE_SIZE);
        assert!(initial.has_older);
        scope.load_older();
        assert_eq!(
            load(root, &scope, &cancel).unwrap().rows.len(),
            2 * PAGE_SIZE
        );
        for _ in 0..MAX_COMMITS / PAGE_SIZE {
            scope.load_older();
        }
        let start = Instant::now();
        let capped = load(root, &scope, &cancel).unwrap();
        eprintln!(
            "Git and graph layout, 200 rows: {initial_time:?}, 1,000 rows: {:?}",
            start.elapsed()
        );
        assert_eq!(capped.rows.len(), MAX_COMMITS);
        assert!(capped.has_older);
        assert_eq!(initial.rows[0].id, capped.rows[0].id);
        assert!(capped.rows.last().unwrap().continues);
        Ok(())
    }

    #[test]
    fn connects_merge_parents_and_rejoins_a_shared_ancestor() {
        let commit = |id: &str, parents: &[&str]| Commit {
            id: id.into(),
            parents: parents.iter().map(|&parent| parent.into()).collect(),
            short: String::new(),
            refs: String::new(),
            subject: String::new(),
            author: String::new(),
            date: String::new(),
        };
        let log = layout(
            vec![
                commit("merge", &["main", "feature"]),
                commit("feature", &["base"]),
                commit("main", &["base"]),
                commit("base", &["outside"]),
            ],
            PAGE_SIZE,
        );
        assert_eq!(log.width, 2);
        let [merge, feature, main, base] = log.rows.as_slice() else {
            panic!("expected four graph rows");
        };
        assert_eq!(
            (merge.node, main.node, feature.node, base.node),
            (0, 0, 1, 0)
        );
        assert_eq!(
            merge.links.iter().filter(|link| link.from_commit).count(),
            2
        );
        assert!(
            feature
                .links
                .iter()
                .any(|link| !link.from_commit && (link.from, link.to) == (0, 0))
        );
        assert!(
            main.links
                .iter()
                .any(|link| link.from_commit && (link.from, link.to) == (0, 0))
        );
        assert!(
            main.links
                .iter()
                .any(|link| !link.from_commit && (link.from, link.to) == (1, 0))
        );
        assert!(base.incoming && base.continues && base.links.is_empty());
    }
}
