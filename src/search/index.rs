use super::*;
use crate::project::Project;
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, fs, time::SystemTime};

const MAX_DIRS: usize = 8192;
const MAX_ENTRIES: usize = 120_000;
const MAX_CACHE: u64 = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Listing {
    modified: SystemTime,
    children: Vec<(String, bool)>,
}
type Listings = BTreeMap<PathBuf, Listing>;

#[derive(Serialize, Deserialize)]
struct Saved {
    root: PathBuf,
    policy: String,
    directories: Listings,
}

pub(super) struct ProjectIndex {
    pub(super) entries: Vec<Entry>,
    pub(super) limited: bool,
    pub(super) skipped: usize,
    pub(super) show_hidden: bool,
    pub(super) visibility: Option<Arc<FileVisibility>>,
    saved: Saved,
    reused: usize,
    elapsed: Duration,
    cache_error: Option<String>,
    symbols: Arc<SymbolCache>,
}

// Only identifiers and positions are persisted. Search snippets and unsaved
// document contents stay out of the disk cache.
#[derive(Serialize, Deserialize)]
struct Declarations {
    stamp: (SystemTime, u64),
    hits: Vec<Declaration>,
}

#[derive(Serialize, Deserialize)]
struct Declaration {
    title: String,
    span: Span,
    bytes: Range<usize>,
    is_type: bool,
    #[serde(skip)]
    excerpt: Option<String>,
}

struct SymbolCache {
    disk: Option<PathBuf>,
    rebuild: bool,
    loaded: std::sync::Once,
    data: std::sync::Mutex<HashMap<PathBuf, Declarations>>,
    dirty: AtomicBool,
    write_failed: AtomicBool,
}

impl SymbolCache {
    fn new(disk: Option<PathBuf>, rebuild: bool) -> Self {
        Self {
            disk,
            rebuild,
            loaded: std::sync::Once::new(),
            data: Default::default(),
            dirty: AtomicBool::new(false),
            write_failed: AtomicBool::new(false),
        }
    }

    fn load(&self) {
        self.loaded.call_once(|| {
            if self.rebuild {
                return;
            }
            let Some(path) = &self.disk else {
                return;
            };
            let Ok(file) = fs::File::open(path) else {
                return;
            };
            let mut bytes = Vec::new();
            if file.take(MAX_CACHE + 1).read_to_end(&mut bytes).is_err()
                || bytes.len() as u64 > MAX_CACHE
            {
                return;
            }
            let Ok(mut cache) = serde_json::from_slice::<HashMap<PathBuf, Declarations>>(&bytes)
            else {
                return;
            };
            if cache.len() > 8192 {
                return;
            }
            cache.retain(|_, data| {
                data.hits.len() <= 32
                    && data.hits.iter().all(|hit| {
                        hit.bytes.start < hit.bytes.end
                            && hit.bytes.end as u64 <= data.stamp.1
                            && hit.bytes.len() == hit.title.len()
                            && hit.span.start.line <= hit.span.end.line
                            && hit.span.end.line as u64 <= data.stamp.1
                    })
            });
            *self.data.lock().unwrap() = cache;
        });
    }
}

fn stamp(dir: &Path) -> Option<SystemTime> {
    let metadata = fs::symlink_metadata(dir).ok()?;
    metadata.is_dir().then(|| metadata.modified().ok())?
}

fn load(path: &Path, root: &Path, policy: &str) -> Option<Listings> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_CACHE {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_CACHE).read_to_end(&mut bytes).ok()?;
    let saved: Saved = serde_json::from_slice(&bytes).ok()?;
    (saved.root == root && saved.policy == policy).then_some(saved.directories)
}

fn save(path: &Path, saved: &impl Serialize) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    {
        let mut out = std::io::BufWriter::new(&mut file);
        serde_json::to_writer(&mut out, saved)?;
        std::io::Write::flush(&mut out)?;
    }
    if file.as_file().metadata()?.len() > MAX_CACHE {
        return Err(io::Error::other("Index exceeds cache budget"));
    }
    file.persist(path)?;
    Ok(())
}

impl ProjectIndex {
    pub(super) fn matches_root(&self, root: &Path) -> bool {
        self.saved.root == root
    }
    #[cfg(test)]
    pub(super) fn scan(
        root: &Path,
        hidden: bool,
        visibility: Option<Arc<FileVisibility>>,
        stop: &AtomicBool,
    ) -> Arc<Self> {
        Self::build(root, hidden, visibility, stop, false, &[])
    }

    pub(super) fn build(
        root: &Path,
        show_hidden: bool,
        visibility: Option<Arc<FileVisibility>>,
        stop: &AtomicBool,
        rebuild: bool,
        excluded: &[PathBuf],
    ) -> Arc<Self> {
        Self::build_at(
            root,
            show_hidden,
            visibility,
            stop,
            rebuild,
            excluded,
            dirs::cache_dir(),
        )
    }

    fn build_at(
        root: &Path,
        show_hidden: bool,
        visibility: Option<Arc<FileVisibility>>,
        stop: &AtomicBool,
        rebuild: bool,
        excluded: &[PathBuf],
        cache: Option<PathBuf>,
    ) -> Arc<Self> {
        let start = Instant::now();
        let policy = format!(
            "v1-{show_hidden}-{}",
            serde_json::to_string(&visibility.as_deref()).unwrap_or_default()
        );
        let path = cache.map(|dir| {
            dir.join("sill/search")
                .join(format!("{:016x}.json", fingerprint(&(root, &policy))))
        });
        let mut old = path
            .as_deref()
            .filter(|_| !rebuild)
            .and_then(|path| load(path, root, &policy))
            .unwrap_or_default();
        let mut result = Self {
            entries: vec![],
            limited: false,
            skipped: 0,
            show_hidden,
            visibility,
            saved: Saved {
                root: root.to_owned(),
                policy,
                directories: Listings::new(),
            },
            reused: 0,
            elapsed: Duration::ZERO,
            cache_error: None,
            symbols: Arc::new(SymbolCache::new(
                path.as_deref().map(|p| p.with_extension("symbols-v1.json")),
                rebuild,
            )),
        };
        let project = std::cell::LazyCell::new(|| Project::open(root));
        let mut pending = VecDeque::from([root.to_owned()]);
        let mut changed = false;
        'walk: while let Some(dir) = pending.pop_front() {
            if stop.load(Ordering::Relaxed) {
                return Arc::new(result);
            }
            let Some(modified) = stamp(&dir) else {
                result.skipped += 1;
                continue;
            };
            let listing = if let Some(cached) = old.remove(&dir).filter(|v| v.modified == modified)
            {
                result.reused += 1;
                cached
            } else {
                changed = true;
                let Ok(project) = project.as_ref() else {
                    result.skipped += 1;
                    break;
                };
                let Ok(entries) = project.entries(&dir, show_hidden, result.visibility.as_deref())
                else {
                    result.skipped += 1;
                    continue;
                };
                Listing {
                    modified,
                    children: entries
                        .into_iter()
                        .filter(|e| !e.is_dir || !e.name.eq_ignore_ascii_case(".git"))
                        .filter_map(|e| {
                            if e.path.file_name()?.to_str() != Some(&e.name) {
                                result.skipped += 1;
                                return None;
                            }
                            Some((e.name, e.is_dir))
                        })
                        .collect(),
                }
            };
            for (name, is_dir) in &listing.children {
                if result.entries.len() >= MAX_ENTRIES {
                    result.limited = true;
                    break 'walk;
                }
                if Path::new(name).file_name() != Some(name.as_ref())
                    || name.eq_ignore_ascii_case(".git") && *is_dir
                {
                    result.skipped += 1;
                    continue;
                }
                let path = dir.join(name);
                if *is_dir {
                    if excluded
                        .iter()
                        .any(|entry| path.strip_prefix(root) == Ok(entry.as_path()))
                    {
                        continue;
                    }
                    if pending.len() + result.saved.directories.len() + 1 >= MAX_DIRS {
                        result.limited = true;
                        continue;
                    }
                    pending.push_back(path.clone());
                }
                result.entries.push(Entry {
                    path,
                    name: name.clone(),
                    is_dir: *is_dir,
                });
            }
            result.saved.directories.insert(dir, listing);
        }
        if changed
            && !result.limited
            && result.skipped == 0
            && !stop.load(Ordering::Relaxed)
            && let Some(path) = path
            && let Err(error) = save(&path, &result.saved)
        {
            result.cache_error = Some(error.to_string());
        }
        result.elapsed = start.elapsed();
        Arc::new(result)
    }

    pub(super) fn persist_symbols(&self) {
        let Some(path) = &self.symbols.disk else {
            return;
        };
        if !self.symbols.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let data = self.symbols.data.lock().unwrap();
        let result = save(path, &*data);
        self.symbols
            .write_failed
            .store(result.is_err(), Ordering::Relaxed);
    }

    // Only closed documents use this cache. Live buffers always win.
    pub(super) fn declarations(
        &self,
        path: &Path,
        query: &str,
        types: bool,
        results: &mut Results,
        count: &mut usize,
        limit: usize,
    ) -> io::Result<usize> {
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() {
            return Err(io::Error::other("Source is no longer a regular file"));
        }
        let stamp = (metadata.modified()?, metadata.len());
        self.symbols.load();
        let append = |data: &Declarations, results: &mut Results, count: &mut usize| {
            for hit in &data.hits {
                if (!types || hit.is_type) && name_score(&hit.title, query).is_some() {
                    *count += 1;
                    if *count > limit {
                        results.limited = true;
                        break;
                    }
                    results.hits.push(Hit {
                        kind: HitKind::Symbol,
                        path: path.into(),
                        title: hit.title.clone(),
                        detail: format!(
                            "{}:{}",
                            path.strip_prefix(&self.saved.root)
                                .unwrap_or(path)
                                .display(),
                            hit.span.start.line as usize + 1
                        ),
                        span: Some(hit.span),
                        bytes: hit.bytes.clone(),
                        stamp: 0,
                        excerpt: hit.excerpt.clone(),
                        context: None,
                        git_reference: None,
                    });
                }
            }
        };
        if let Some(data) = self
            .symbols
            .data
            .lock()
            .unwrap()
            .get(path)
            .filter(|data| data.stamp == stamp)
        {
            append(data, results, count);
            return Ok(0);
        }
        let source = read_search_source(path)?;
        let lines = LineIndex::new(&source);
        let mut hits = vec![];
        let mut cost = 0;
        for_each_symbol(path, &source, "", |range, _, kind| {
            let span = lines.span(&source, &range);
            let line = span.start.line as usize;
            let (excerpt, _) = preview(&source, &range, lines.starts[line]);
            cost += path.as_os_str().len() * 2 + excerpt.len() + range.len() + 256;
            hits.push(Declaration {
                title: source[range.clone()].into(),
                span,
                bytes: range,
                is_type: kind == DeclarationKind::Type,
                excerpt: Some(excerpt),
            });
            true
        });
        let data = Declarations { stamp, hits };
        append(&data, results, count);
        let mut cache = self.symbols.data.lock().unwrap();
        if (cache.len() < 8192 || cache.contains_key(path)) && cost <= 8192 {
            self.symbols.dirty.store(true, Ordering::Relaxed);
            cache.insert(path.into(), data);
        }
        Ok(source.len())
    }
}

// Own the native watch on its worker. Dropping the workspace disconnects
// the channel, so setup and platform-specific teardown never block a frame.
pub(super) struct Events {
    _lifetime: mpsc::Sender<()>,
    changed: Arc<AtomicBool>,
    online: Arc<AtomicBool>,
}
impl Events {
    fn new(root: &Path, ctx: &egui::Context) -> Self {
        use notify::{EventKind, RecursiveMode, Watcher};
        let root = root.to_owned();
        let viewport = ctx.viewport_id();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let changed = Arc::new(AtomicBool::new(false));
        let online = Arc::new(AtomicBool::new(false));
        let wake = changed.clone();
        let active = online.clone();
        let _ = thread::Builder::new()
            .name("sill-project-events".into())
            .spawn(move || {
                let callback_active = active.clone();
                let Ok(mut watcher) =
                    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                        match result {
                            Ok(event) if matches!(event.kind, EventKind::Access(_)) => return,
                            Ok(event)
                                if !event.paths.is_empty()
                                    && event.paths.iter().all(|p| {
                                        p.components().any(|c| c.as_os_str() == ".git")
                                    }) =>
                            {
                                return;
                            }
                            Err(_) => callback_active.store(false, Ordering::Relaxed),
                            _ => (),
                        }
                        if !wake.swap(true, Ordering::Relaxed) {
                            ctx.request_repaint_of(viewport);
                        }
                    })
                else {
                    return;
                };
                if watcher.watch(&root, RecursiveMode::Recursive).is_ok() {
                    active.store(true, Ordering::Relaxed);
                    let _ = rx.recv();
                }
            });
        Self {
            _lifetime: tx,
            changed,
            online,
        }
    }
}

pub(super) struct Watch {
    stop: Arc<AtomicBool>,
    result: mpsc::Receiver<Option<Arc<ProjectIndex>>>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}
impl Search {
    #[cfg(all(test, unix))]
    pub(crate) fn benchmark_index(root: &Path) -> usize {
        let index =
            ProjectIndex::build_at(root, false, None, &AtomicBool::new(false), true, &[], None);
        assert!(!index.limited);
        index.entries.iter().filter(|entry| !entry.is_dir).count()
    }

    pub(crate) fn index_status(&self) -> String {
        if self.index_paused {
            return "Background indexing paused".into();
        }
        if self.watch.is_some() && self.index.is_none() {
            return "Indexing project…".into();
        }
        self.index.as_ref().map_or_else(
            || "Waiting for project scan".into(),
            |idx| {
                format!(
                    "{} entries · {} folders · {} reused · {} skipped · {} ms{}{}{}",
                    idx.entries.len(),
                    idx.saved.directories.len(),
                    idx.reused,
                    idx.skipped,
                    idx.elapsed.as_millis(),
                    if idx.symbols.write_failed.load(Ordering::Relaxed) {
                        " · symbols in memory only, rebuild to retry"
                    } else {
                        ""
                    },
                    if idx.limited { " · limit reached" } else { "" },
                    idx.cache_error
                        .as_ref()
                        .map_or(String::new(), |err| format!(" · memory only ({err})"))
                )
            },
        )
    }

    pub(crate) fn index_paused(&self) -> bool {
        self.index_paused
    }
    pub(crate) fn pause_index(&mut self, pause: bool) {
        self.events = None;
        self.event_due = None;
        self.index_paused = pause;
        self.watch = None;
        self.next_check = None;
        if pause {
            self.index = None;
        }
    }

    pub(crate) fn rebuild(&mut self) {
        self.index_paused = false;
        self.invalidate_project_index();
        self.force = true;
    }

    pub(crate) fn index_stats(&self) -> (usize, usize, usize, bool) {
        self.index.as_ref().map_or((0, 0, 0, false), |idx| {
            (
                idx.entries.len(),
                idx.saved.directories.len(),
                idx.symbols.data.try_lock().map_or(0, |map| map.len()),
                self.events
                    .as_ref()
                    .is_some_and(|events| events.online.load(Ordering::Relaxed)),
            )
        })
    }
    pub(crate) fn suspend_scan(&mut self) {
        if self.watch.take().is_some() || self.events.is_some() {
            self.next_check = None;
        }
        self.events = None;
    }
    pub(crate) fn watch_project(&mut self, root: &Path, ctx: &egui::Context) {
        if self.index_paused {
            return;
        }
        let events = self.events.get_or_insert_with(|| Events::new(root, ctx));
        if events.changed.swap(false, Ordering::Relaxed) && self.event_due.is_none() {
            self.event_due = Some(Instant::now() + Duration::from_millis(220));
        }
        let online = events.online.load(Ordering::Relaxed);
        if let Some(wait) = self
            .event_due
            .and_then(|due| due.checked_duration_since(Instant::now()))
        {
            ctx.request_repaint_after(wait);
        }
        if let Some(watch) = &self.watch {
            match watch.result.try_recv() {
                Ok(next) => {
                    if let Some(next) = next {
                        self.index = Some(next);
                        if self.open
                            && self.review.is_none()
                            && self.excluded.is_empty()
                            && !matches!(
                                self.scope,
                                Scope::Actions | Scope::Git | Scope::Dependencies
                            )
                        {
                            self.restart(Duration::ZERO)
                        }
                    }
                    self.watch = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.watch = None,
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        let event = self.event_due.is_some_and(|at| at <= Instant::now());
        if self.running.is_some() || !event && self.next_check.is_some_and(|at| at > Instant::now())
        {
            return;
        }
        self.event_due = None;
        let interval = Duration::from_secs(if online { 60 } else { 5 });
        self.next_check = Some(Instant::now() + interval);
        ctx.request_repaint_after(interval);
        if event
            && self.open
            && self.review.is_none()
            && self.excluded.is_empty()
            && matches!(self.scope, Scope::Text)
        {
            self.restart(Duration::ZERO);
        }
        let current = self.index.clone();
        let root = root.to_owned();
        let ctx = ctx.clone();
        let viewport = ctx.viewport_id();
        let (sender, result) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        self.watch = Some(Watch {
            stop: stop.clone(),
            result,
        });
        let force = std::mem::take(&mut self.force);
        let excluded = self.excluded_dirs.clone();
        thread::spawn(move || {
            let stale = current.as_ref().is_none_or(|idx| {
                idx.skipped > 0
                    || idx.saved.directories.iter().any(|(path, item)| {
                        stop.load(Ordering::Relaxed) || stamp(path) != Some(item.modified)
                    })
            });
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let next = stale.then(|| {
                let mut next = ProjectIndex::build(
                    &root,
                    current.as_ref().is_some_and(|idx| idx.show_hidden),
                    current.as_ref().and_then(|idx| idx.visibility.clone()),
                    &stop,
                    force,
                    &excluded,
                );
                // Additions and renames invalidate listings. Individual declarations
                // still check the file stamp on every lookup.
                if !force
                    && let Some(previous) = current
                    && previous.matches_root(&root)
                    && let Some(index) = Arc::get_mut(&mut next)
                {
                    index.symbols = previous.symbols.clone();
                }
                next
            });
            let _ = sender.send(next);
            ctx.request_repaint_of(viewport);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a native filesystem event stream"]
    fn native_event_refreshes_project_index() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut search = Search::default();
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(8);
        let wait = |search: &mut Search, n| loop {
            search.watch_project(&root, &ctx);
            let (entries, _, _, online) = search.index_stats();
            if online && entries == n {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "Watcher did not deliver an update. {:?}",
                search.index_stats()
            );
            thread::sleep(Duration::from_millis(25));
        };
        wait(&mut search, 0);
        search.next_check = Some(Instant::now() + Duration::from_secs(90));
        fs::write(root.join("event.rs"), "fn event() {}")?;
        wait(&mut search, 1);
        search.pause_index(true);
        assert!(search.events.is_none());
        Ok(())
    }

    #[test]
    fn refreshes_changed_directories_and_symbols() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let stop = AtomicBool::new(false);
        let source = root.join("lib.rs");
        fs::write(&source, "fn render_one() {}")?;
        let index = ProjectIndex::scan(&root, false, None, &stop);
        let query = |term: &str| -> io::Result<(usize, usize)> {
            let mut count = 0;
            let bytes = index.declarations(
                &source,
                term,
                false,
                &mut Results::default(),
                &mut count,
                250,
            )?;
            Ok((count, bytes))
        };
        assert_eq!(query("one")?.0, 1);
        assert_eq!(query("one")?, (1, 0));
        fs::write(&source, "fn render_second() {}")?;
        assert_eq!(query("one")?.0, 0);
        assert_eq!(query("second")?.0, 1);
        fs::create_dir(root.join("ignore"))?;
        fs::rename(&source, root.join("ignore/changed.rs"))?;
        let next = ProjectIndex::build(&root, false, None, &stop, false, &["ignore".into()]);
        assert!(next.entries.is_empty());
        let next = ProjectIndex::scan(&root, false, None, &stop);
        assert!(next.entries.iter().any(|e| e.name == "changed.rs"));
        assert!(!next.entries.iter().any(|e| e.name == "lib.rs"));
        Ok(())
    }

    #[test]
    fn symbols_survive_reopening_without_source_lines_and_recover_from_corruption() -> io::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let cache = tempfile::tempdir()?;
        let source = root.join("example.rs");
        fs::write(&source, "fn version_one() {} // private comment")?;
        let stop = AtomicBool::new(false);
        let build = || {
            ProjectIndex::build_at(
                &root,
                false,
                None,
                &stop,
                false,
                &[],
                Some(cache.path().into()),
            )
        };
        let search = |idx: &ProjectIndex, name: &str| -> io::Result<(usize, usize)> {
            let mut count = 0;
            let bytes = idx.declarations(
                &source,
                name,
                false,
                &mut Results::default(),
                &mut count,
                250,
            )?;
            idx.persist_symbols();
            Ok((count, bytes))
        };
        let idx = build();
        assert!(search(&idx, "one")?.1 > 0);
        let path = idx.symbols.disk.as_ref().unwrap();
        assert!(!fs::read_to_string(path)?.contains("private comment"));
        assert_eq!(search(&build(), "one")?, (1, 0));
        fs::write(path, b"broken")?;
        assert!(search(&build(), "one")?.1 > 0);
        fs::write(&source, "fn version_two() {}")?;
        assert_eq!(search(&build(), "one")?.0, 0);
        assert_eq!(search(&build(), "two")?, (1, 0));
        Ok(())
    }

    #[test]
    fn reuses_unchanged_directories_and_recovers_from_a_corrupt_cache() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let cache = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let stop = AtomicBool::new(false);
        let build = || {
            ProjectIndex::build_at(
                &root,
                false,
                None,
                &stop,
                false,
                &[],
                Some(cache.path().into()),
            )
        };
        fs::create_dir(root.join("src"))?;
        assert_eq!(build().reused, 0);
        assert_eq!(build().reused, 2);
        let file = fs::read_dir(cache.path().join("sill/search"))?
            .next()
            .unwrap()?;
        fs::write(file.path(), b"broken")?;
        assert_eq!(build().reused, 0);
        assert_eq!(build().reused, 2);
        Ok(())
    }

    #[test]
    #[ignore = "generated project performance check"]
    fn measure_incremental_index() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let stop = AtomicBool::new(false);
        for i in 0..400 {
            let folder = root.join(format!("module{i}"));
            fs::create_dir(&folder)?;
            for j in 0..5 {
                fs::write(
                    folder.join(format!("item{j}.rs")),
                    format!(
                        "fn method_{i}_{j}() {{}}\n{}",
                        "// filler sample\n".repeat(120)
                    ),
                )?;
            }
        }
        let cache = tempfile::tempdir()?;
        let build = |force| {
            ProjectIndex::build_at(
                &root,
                false,
                None,
                &stop,
                force,
                &[],
                Some(cache.path().into()),
            )
        };
        let start = Instant::now();
        let index = build(true);
        assert!(index.cache_error.is_none(), "{:?}", index.cache_error);
        assert_eq!(index.entries.len(), 2400);
        let cold = start.elapsed();
        let mut results = vec![];
        for _ in 0..5 {
            let start = Instant::now();
            let index = build(false);
            assert_eq!(index.reused, 401);
            assert_eq!(index.entries.len(), 2400);
            results.push(start.elapsed());
        }
        results.sort();
        let mut times = vec![];
        for _ in 0..6 {
            let start = Instant::now();
            let mut count = 0;
            for entry in index.entries.iter().filter(|e| !e.is_dir) {
                index.declarations(
                    &entry.path,
                    "method_399_4",
                    false,
                    &mut Results::default(),
                    &mut count,
                    250,
                )?;
            }
            assert!(count >= 1);
            times.push(start.elapsed());
        }
        times[1..].sort();
        index.persist_symbols();
        assert!(!index.symbols.write_failed.load(Ordering::Relaxed));
        let reopened = build(false);
        let start = Instant::now();
        let mut count = 0;
        for entry in reopened.entries.iter().filter(|e| !e.is_dir) {
            assert_eq!(
                reopened.declarations(
                    &entry.path,
                    "method_399_4",
                    false,
                    &mut Results::default(),
                    &mut count,
                    250
                )?,
                0
            );
        }
        assert!(count >= 1);
        let reopened_time = start.elapsed();
        assert!(
            cold < Duration::from_secs(8)
                && results[2] < Duration::from_secs(3)
                && times[3] < Duration::from_secs(3)
                && reopened_time < Duration::from_secs(3),
            "Index regression. Cold {cold:?}, warm {:?}, symbols {:?}, reopened {reopened_time:?}",
            results[2],
            times[3]
        );
        eprintln!("Reopened symbol search {reopened_time:?}");
        eprintln!(
            "Index cold {cold:?}, warm {:?}, symbol cold {:?}, warm {:?}",
            results[2], times[0], times[3]
        );
        Ok(())
    }
}
