//! Git workspace state, background local Git reads, incremental `PathIndex` streaming,
//! example replay/reset, evidence import, source revocation, cross-feature navigation,
//! and actual Compute hit routing.

#[path = "workspace/menus.rs"]
pub(super) mod menus;
#[path = "workspace/path_index.rs"]
pub(super) mod path_index;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, mpsc};
use std::time::{Duration, Instant};

use gpui_graph::ViewportTransform;
use gpui_graph_canvas::GraphCanvasHost as _;
use gpui_graph_history::example;
use gpui_graph_history::local::{
    DetailedComparison, HeadState, IndexCoverage, LocalRef, PathIndex, Repository, WalkOptions,
};
use gpui_graph_history::model::{self, Comparison, ResolvedObject, Snapshot};
use gpui_graph_history::navigation::{
    ActivationGuard, CameraState, Entry, Feature, FocusTarget, Lens, Location, NavigationHistory,
    PREVIEW_DELAY_MS, PreviewState, RefreshOutcome, RequestGate, Tab, Transition, commit_key,
    parse_commit_oid, resolve_refresh,
};
use gpui_kit::{App, AppContext as _, Context, PathPromptOptions, SharedString, Task, Window};

use self::path_index::{LocalPathSearchProvider, local_path_provider_id};
use super::FleetApp;
use super::git_graph::GraphEvent;
use super::inspector;
use crate::host::{Subject, View};

const INITIAL_COMMIT_LIMIT: usize = 250;
const PATH_INDEX_BATCH_SIZE: usize = 256;
const PATH_PROGRESS_POLL_MS: u64 = 200;
const INITIAL_PATCH_BYTES: usize = 128 * 1024;
const PATCH_INCREMENT_BYTES: usize = 256 * 1024;
const MAX_PATCH_BYTES: usize = 8 * 1024 * 1024;
const MAX_EVIDENCE_IMPORT_BYTES: u64 = 16 * 1024 * 1024;

pub(super) const DRAWER_MIN_WIDTH: f32 = 300.0;
pub(super) const DRAWER_MAX_WIDTH: f32 = 480.0;
pub(super) const DRAWER_DEFAULT_WIDE: f32 = 348.0;
pub(super) const DRAWER_DEFAULT_COMPACT: f32 = 308.0;
pub(super) const SEARCH_DOCK_WIDTH: f32 = 280.0;
pub(super) const MIN_CLEAR_CANVAS_WITH_DOCK: f32 = 520.0;
pub(super) const MIN_CLEAR_CANVAS_SPLIT: f32 = 420.0;

/// Transient shell popover open in Git mode (dismissed first on Escape).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivePopover {
    SourceMenu,
    OverflowMenu,
    ComparePicker,
}

#[derive(Debug, Clone)]
pub(super) struct ComputeRestore {
    pub(super) view: View,
    pub(super) in_history: bool,
    pub(super) camera: ViewportTransform,
    pub(super) framed_in: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct HostNavState {
    pub(super) inspector_anchor: inspector::Anchor,
    pub(super) compute: Option<ComputeRestore>,
}

pub(super) struct LocalRepoState {
    pub(super) repo: Repository,
    pub(super) head_state: Option<HeadState>,
    pub(super) local_refs: Vec<LocalRef>,
    pub(super) has_more: bool,
    pub(super) shallow_roots: Vec<String>,
    pub(super) selected_ref: Option<String>,
    /// Immutable resolved full OID for the currently loaded snapshot tip.
    pub(super) immutable_tip: String,
    /// Per-source monotonic generation bumped on reopen, ref switch, refresh, import, or revoke.
    pub(super) epoch: u64,
    pub(super) cancel: Arc<AtomicBool>,
}

/// Shell-owned Git workspace state shared read-only with sibling UI modules.
pub(crate) struct GitState {
    pub(crate) active: bool,
    pub(crate) sources: Vec<Arc<Snapshot>>,
    pub(crate) location: Location,
    pub(crate) preview: Option<String>,
    pub(crate) comparison: Option<Arc<Comparison>>,
    pub(crate) detailed_comparison: Option<Arc<DetailedComparison>>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) status_note: Option<String>,
    pub(crate) refresh_outcome: Option<RefreshOutcome>,
    pub(crate) example_loaded: bool,
    pub(crate) example_replayed: bool,
    /// Set by `--git <private>` launches without live/explicit Compute so synthetic sample Compute
    /// never mixes into private search until Compute is explicitly opened.
    pub(crate) defer_sample_compute: bool,
    pub(crate) revoked_sources: BTreeSet<String>,
    pub(crate) patch_limit_bytes: usize,
    /// Local repository changed-path indexes keyed by `Snapshot.id`.
    pub(crate) path_indexes: BTreeMap<String, Arc<PathIndex>>,
    /// Incremental path-indexing coverage keyed by `Snapshot.id`.
    pub(crate) path_index_coverage: BTreeMap<String, IndexCoverage>,
    /// Full-ancestry matching commit OIDs for an active local `location.path` filter (no fabricated comparisons).
    pub(crate) scoped_oids: Option<Arc<BTreeSet<String>>>,
    pub(super) local_repos: BTreeMap<String, LocalRepoState>,
    pub(super) nav: NavigationHistory<HostNavState>,
    pub(super) request_gate: RequestGate,
    pub(super) preview_state: PreviewState,
    pub(super) activation_guard: ActivationGuard,
    pub(super) preview_task: Option<Task<()>>,
    pub(super) active_popover: Option<ActivePopover>,
    pub(super) drawer_width: f32,
    pub(super) drawer_resizing: Option<(f32, f32)>,
    pub(super) drawer_overlay_open: bool,
    started_at: Instant,
}

impl GitState {
    pub(super) fn new(compact: bool) -> Self {
        Self {
            active: false,
            sources: Vec::new(),
            location: Location::default(),
            preview: None,
            comparison: None,
            detailed_comparison: None,
            loading: false,
            error: None,
            status_note: None,
            refresh_outcome: None,
            example_loaded: false,
            example_replayed: false,
            defer_sample_compute: false,
            revoked_sources: BTreeSet::new(),
            patch_limit_bytes: INITIAL_PATCH_BYTES,
            path_indexes: BTreeMap::new(),
            path_index_coverage: BTreeMap::new(),
            scoped_oids: None,
            local_repos: BTreeMap::new(),
            nav: NavigationHistory::new(Entry::default()),
            request_gate: RequestGate::new(),
            preview_state: PreviewState::new(),
            activation_guard: ActivationGuard::new(),
            preview_task: None,
            active_popover: None,
            drawer_width: if compact {
                DRAWER_DEFAULT_COMPACT
            } else {
                DRAWER_DEFAULT_WIDE
            },
            drawer_resizing: None,
            drawer_overlay_open: false,
            started_at: Instant::now(),
        }
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    /// Snapshot currently selected by `self.location.source`.
    pub(crate) fn source(&self) -> Option<&Snapshot> {
        self.sources
            .iter()
            .find(|s| s.id == self.location.source)
            .or_else(|| self.sources.first())
            .map(Arc::as_ref)
    }

    pub(crate) fn source_arc(&self, id: &str) -> Option<Arc<Snapshot>> {
        self.sources
            .iter()
            .find(|s| s.id == id || s.case_id.as_deref() == Some(id))
            .cloned()
    }

    pub(crate) fn is_example_source(&self, id: &str) -> bool {
        id.starts_with("zed-example:")
            || self
                .source_arc(id)
                .is_some_and(|s| s.id.starts_with("zed-example:"))
    }

    pub(crate) fn is_local_source(&self, id: &str) -> bool {
        self.local_repos.contains_key(id)
    }

    pub(crate) fn local_refs(&self, source_id: &str) -> &[LocalRef] {
        self.local_repos
            .get(source_id)
            .map_or(&[], |entry| entry.local_refs.as_slice())
    }

    pub(crate) fn head_state(&self, source_id: &str) -> Option<&HeadState> {
        self.local_repos
            .get(source_id)
            .and_then(|entry| entry.head_state.as_ref())
    }

    pub(crate) fn has_more_commits(&self, source_id: &str) -> bool {
        self.local_repos
            .get(source_id)
            .is_some_and(|entry| entry.has_more)
    }

    pub(super) fn shallow_roots(&self, source_id: &str) -> &[String] {
        self.local_repos
            .get(source_id)
            .map_or(&[], |entry| entry.shallow_roots.as_slice())
    }

    pub(crate) fn path_coverage(&self, source_id: &str) -> Option<&IndexCoverage> {
        self.path_index_coverage.get(source_id)
    }

    /// Effective object key for the inspector, honoring hover preview only in History or unpinned Details.
    pub(crate) fn active_display_key(&self) -> (&str, bool) {
        self.preview_state.displayed_key(&self.location)
    }

    fn is_source_revoked(&self, id: &str) -> bool {
        self.revoked_sources.contains(id)
            || (id.starts_with("zed-example:") && self.revoked_sources.contains("example:zed"))
    }

    fn resolve_source_id(&self, id: &str) -> Option<String> {
        if self.is_source_revoked(id) {
            return None;
        }
        self.sources
            .iter()
            .find(|s| {
                !self.is_source_revoked(&s.id) && (s.id == id || s.case_id.as_deref() == Some(id))
            })
            .map(|s| s.id.clone())
    }

    fn upsert_source(&mut self, snapshot: Arc<Snapshot>) {
        if let Some(slot) = self.sources.iter_mut().find(|s| s.id == snapshot.id) {
            *slot = snapshot;
        } else {
            self.sources.push(snapshot);
        }
    }

    fn bump_local_epoch(&mut self, source_id: &str) -> Option<(u64, Arc<AtomicBool>)> {
        let entry = self.local_repos.get_mut(source_id)?;
        entry.cancel.store(true, Ordering::Relaxed);
        entry.epoch = entry.epoch.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        entry.cancel = cancel.clone();
        Some((entry.epoch, cancel))
    }

    fn local_epoch_matches(
        &self,
        source_id: &str,
        epoch: u64,
        perm_epoch: u64,
        tip_oid: &str,
    ) -> bool {
        !self.is_source_revoked(source_id)
            && self.request_gate.permission_epoch() == perm_epoch
            && self
                .local_repos
                .get(source_id)
                .is_some_and(|entry| entry.epoch == epoch && entry.immutable_tip == tip_oid)
    }
}

fn to_camera_state(transform: ViewportTransform) -> CameraState {
    CameraState::new(transform.pan_x, transform.pan_y, transform.zoom)
}

fn from_camera_state(camera: CameraState) -> ViewportTransform {
    ViewportTransform::new(camera.pan_x, camera.pan_y, camera.zoom)
}

/// Preserve locally imported evidence, curated links, passages, and PR metadata across commit reloads.
fn preserve_imported_evidence(target: &mut Snapshot, previous: &Snapshot) {
    if !previous.evidence.is_empty() && target.evidence.is_empty() {
        target.evidence = previous.evidence.clone();
    }
    if !previous.links.is_empty() && target.links.is_empty() {
        target.links = previous.links.clone();
    }
    if !previous.passages.is_empty() && target.passages.is_empty() {
        target.passages = previous.passages.clone();
    }
    if !previous.pull_requests.is_empty() && target.pull_requests.is_empty() {
        target.pull_requests = previous.pull_requests.clone();
    }
    target.generation = target.generation.max(previous.generation.saturating_add(1));
    target.rebuild_index();
}

fn collect_known_ancestors(snapshot: &Snapshot, key: &str) -> Vec<String> {
    let Some(oid) = parse_commit_oid(key) else {
        return Vec::new();
    };
    let mut ancestors = Vec::new();
    let mut visited = BTreeSet::new();
    let mut queue = std::collections::VecDeque::new();
    if let Some(commit) = snapshot.commit(oid) {
        for parent in &commit.parents {
            if visited.insert(parent.clone()) {
                queue.push_back(parent.clone());
            }
        }
    }
    while let Some(cur) = queue.pop_front() {
        ancestors.push(commit_key(&cur));
        if ancestors.len() >= 32 {
            break;
        }
        if let Some(commit) = snapshot.commit(&cur) {
            for parent in &commit.parents {
                if visited.insert(parent.clone()) {
                    queue.push_back(parent.clone());
                }
            }
        }
    }
    ancestors
}

fn first_parent_chain_oids(snapshot: &Snapshot) -> BTreeSet<String> {
    let mut chain = BTreeSet::new();
    let mut cur = snapshot.tip.as_str();
    while !cur.is_empty() && chain.insert(cur.to_owned()) {
        let Some(next) = snapshot.commit(cur).and_then(|c| c.first_parent()) else {
            break;
        };
        cur = next;
    }
    chain
}

fn compute_scoped_oids_from_index(
    snapshot: &Snapshot,
    path_index: &PathIndex,
    filter_path: &str,
    first_parent: bool,
) -> BTreeSet<String> {
    let mut matched: BTreeSet<String> = path_index
        .commits_matching_path_prefix(filter_path)
        .into_iter()
        .collect();
    if first_parent {
        let mainline = first_parent_chain_oids(snapshot);
        matched.retain(|oid| mainline.contains(oid));
    }
    matched
}

impl FleetApp {
    /// Called before first render on `--git <private>` launches without live/explicit Compute:
    /// opens directly in Git (avoiding a Compute flash) and defers synthetic sample Compute from
    /// search until the user explicitly opens Compute.
    pub(crate) fn defer_sample_compute(&mut self) {
        self.git.defer_sample_compute = true;
        self.git.active = true;
        self.git.nav.update_current_in_place(|entry| {
            entry.feature = Feature::Git;
            entry.focus = FocusTarget::GitCanvas;
        });
    }

    /// Open a local Git repository or linked worktree off the UI thread (§8).
    pub fn open_repository(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // Snapshot the outgoing Compute camera/view BEFORE switching `git.active` so `⌘[` Back
        // restores Compute intact (launcher-audit F3).
        if !self.git.active {
            self.snapshot_live_into_current(cx);
        }
        self.git.active = true;
        self.git.active_popover = None;
        self.git.loading = true;
        self.git.error = None;
        self.git.status_note = None;
        cx.notify();

        let token =
            self.git
                .request_gate
                .issue(format!("opening:{}", path.display()), String::new(), None);

        cx.spawn_in(window, async move |this, cx| {
            let open_path = path.clone();
            let result = cx
                .background_spawn(async move {
                    let repo = Repository::open(&open_path)?;
                    let options = WalkOptions {
                        limit: Some(INITIAL_COMMIT_LIMIT),
                        ..WalkOptions::default()
                    };
                    let snap = repo.snapshot_with_options(None, &options)?;
                    Ok::<_, gpui_graph_history::local::LocalError>((repo, snap))
                })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                if !app.git.request_gate.accepts(&token) {
                    return;
                }
                app.git.loading = false;
                match result {
                    Ok((repo, local_snap)) => {
                        let source_id = local_snap.snapshot.id.clone();
                        app.git.revoked_sources.remove(&source_id);
                        let next_epoch = if let Some(prev) = app.git.local_repos.get(&source_id) {
                            prev.cancel.store(true, Ordering::Relaxed);
                            prev.epoch.wrapping_add(1)
                        } else {
                            1
                        };
                        let cancel = Arc::new(AtomicBool::new(false));
                        let immutable_tip = local_snap.snapshot.tip.clone();
                        let tip_key = if immutable_tip.is_empty() {
                            String::new()
                        } else {
                            commit_key(&immutable_tip)
                        };
                        let selected_ref = (!local_snap.snapshot.selected_ref.is_empty())
                            .then(|| local_snap.snapshot.selected_ref.clone());
                        let has_more = local_snap.has_more;

                        // Preserve any previously imported evidence if reopening the same local worktree.
                        let mut snapshot = local_snap.snapshot;
                        if let Some(prev_snap) = app.git.source_arc(&source_id) {
                            preserve_imported_evidence(&mut snapshot, &prev_snap);
                        }
                        let snap_arc = Arc::new(snapshot);
                        app.git.upsert_source(snap_arc);
                        app.git.path_indexes.remove(&source_id);
                        app.git.path_index_coverage.remove(&source_id);
                        app.git.scoped_oids = None;
                        app.git.local_repos.insert(
                            source_id.clone(),
                            LocalRepoState {
                                repo: repo.clone(),
                                head_state: Some(local_snap.head_state),
                                local_refs: local_snap.local_refs,
                                has_more,
                                shallow_roots: local_snap.shallow_roots,
                                selected_ref,
                                immutable_tip: immutable_tip.clone(),
                                epoch: next_epoch,
                                cancel: cancel.clone(),
                            },
                        );

                        let loc = Location::history(&source_id, &tip_key);
                        let transition = if app.is_empty_initial_git_entry() {
                            Transition::InPlace
                        } else {
                            Transition::Deliberate
                        };
                        app.commit_git_location(loc, transition, true, true, window, cx);
                        app.refresh_search(cx);
                        // Defer full commit ancestry + changed-path indexing until AFTER the first
                        // neighborhood frame renders so cold Stage 1 never contends with 40k+ Git work.
                        app.schedule_local_background_indexing_after_frame(
                            source_id,
                            next_epoch,
                            immutable_tip,
                            repo,
                            has_more,
                            cancel,
                            window,
                            cx,
                        );
                    }
                    Err(err) => {
                        app.git.error = Some(err.recovery_message());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn is_empty_initial_git_entry(&self) -> bool {
        let cur = self.git.nav.current();
        cur.feature == Feature::Git && cur.git.source.is_empty() && cur.git.key.is_empty()
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_local_background_indexing_after_frame(
        &mut self,
        source_id: String,
        epoch: u64,
        immutable_tip: String,
        repo: Repository,
        load_full_commits: bool,
        cancel: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if immutable_tip.is_empty() {
            return;
        }
        let perm_epoch = self.git.request_gate.permission_epoch();
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |app, cx| {
                if cancel.load(Ordering::Relaxed)
                    || !app
                        .git
                        .local_epoch_matches(&source_id, epoch, perm_epoch, &immutable_tip)
                {
                    return;
                }
                app.start_local_background_indexing(
                    source_id,
                    epoch,
                    immutable_tip,
                    repo,
                    load_full_commits,
                    cancel,
                    window,
                    cx,
                );
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn start_local_background_indexing(
        &mut self,
        source_id: String,
        epoch: u64,
        immutable_tip: String,
        repo: Repository,
        load_full_commits: bool,
        cancel: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if immutable_tip.is_empty() {
            return;
        }
        // Register initial Indexing coverage provider backed by a shared RwLock so incremental
        // coverage updates are honest and visible without rebuilding SearchEngine per batch (§8.4).
        let total_hint = (!load_full_commits)
            .then(|| self.git.source_arc(&source_id).map(|s| s.commits.len()))
            .flatten();
        let initial_coverage = IndexCoverage {
            indexed_commits: 0,
            total_commits: total_hint,
            complete: false,
            canceled: false,
            used_commit_graph: repo.has_commit_graph(),
            generation: epoch,
        };
        let shared_coverage = Arc::new(RwLock::new(initial_coverage.clone()));
        self.git
            .path_index_coverage
            .insert(source_id.clone(), initial_coverage);
        if let Some(snap_arc) = self.git.source_arc(&source_id) {
            let provider = Arc::new(LocalPathSearchProvider::with_shared_coverage(
                snap_arc,
                None,
                shared_coverage.clone(),
            ));
            self.palette.register_extra_provider(provider, true);
        }

        let perm_epoch = self.git.request_gate.permission_epoch();
        if load_full_commits {
            self.spawn_background_full_load(
                source_id.clone(),
                epoch,
                perm_epoch,
                immutable_tip.clone(),
                repo.clone(),
                shared_coverage.clone(),
                cancel.clone(),
                window,
                cx,
            );
        }
        self.spawn_background_path_index(
            source_id,
            epoch,
            perm_epoch,
            immutable_tip,
            repo,
            shared_coverage,
            cancel,
            window,
            cx,
        );
    }

    /// Loads full reachable commit ancestry against the **immutable** `tip_oid` (never a movable ref),
    /// merges and rebuilds the snapshot index OFF the UI thread, rejects stale completions via
    /// `(epoch, perm_epoch, tip_oid, cancel)`, and preserves imported evidence & anchors.
    #[allow(clippy::too_many_arguments)]
    fn spawn_background_full_load(
        &mut self,
        source_id: String,
        epoch: u64,
        perm_epoch: u64,
        tip_oid: String,
        repo: Repository,
        shared_coverage: Arc<RwLock<IndexCoverage>>,
        cancel: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(base_snap) = self.git.source_arc(&source_id) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let cancel_bg = cancel.clone();
            let tip_bg = tip_oid.clone();
            let shared_cov_bg = shared_coverage.clone();
            let result = cx
                .background_spawn(async move {
                    if cancel_bg.load(Ordering::Relaxed) {
                        return None;
                    }
                    let options = WalkOptions {
                        limit: None,
                        ..WalkOptions::default()
                    };
                    let commit_window = repo.read_commits_window(&tip_bg, &options).ok()?;
                    if cancel_bg.load(Ordering::Relaxed) {
                        return None;
                    }
                    // Merge commits and rebuild O(1) snapshot index on the background thread
                    // (never taking the UI thread for 40k+ commit reindexing).
                    let mut merged = (*base_snap).clone();
                    let total_commits = commit_window.commits.len();
                    merged.commits = commit_window.commits;
                    merged.generation = merged.generation.saturating_add(1);
                    merged.rebuild_index();
                    if let Ok(mut cov) = shared_cov_bg.write() {
                        cov.total_commits = Some(total_commits);
                    }
                    Some((Arc::new(merged), commit_window.shallow_roots))
                })
                .await;

            let Some((snap_arc, shallow_roots)) = result else {
                return;
            };
            let _ = this.update_in(cx, |app, window, cx| {
                if cancel.load(Ordering::Relaxed)
                    || !app
                        .git
                        .local_epoch_matches(&source_id, epoch, perm_epoch, &tip_oid)
                {
                    return;
                }
                app.git.upsert_source(snap_arc.clone());
                if let Some(entry) = app.git.local_repos.get_mut(&source_id) {
                    entry.has_more = false;
                    entry.shallow_roots = shallow_roots;
                }
                let path_idx = app.git.path_indexes.get(&source_id).cloned();
                let provider = Arc::new(LocalPathSearchProvider::with_shared_coverage(
                    snap_arc.clone(),
                    path_idx,
                    shared_coverage,
                ));
                app.palette.register_extra_provider(provider, true);
                if app.git.active && app.git.location.source == source_id {
                    let camera = app.graph.camera(cx);
                    let anchor = app.inspector.anchor();
                    app.graph
                        .sync(snap_arc, &app.git.location, false, window, cx);
                    app.graph.restore(camera, cx);
                    app.inspector.restore(&anchor);
                }
                app.refresh_search(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Streams changed-path indexing against the immutable `tip_oid` off the UI thread,
    /// coalescing incremental coverage via a bounded channel + shared lock (ZERO full search
    /// reindex per batch) and committing the completed `PathIndex` once finished (§8.4).
    #[allow(clippy::too_many_arguments)]
    fn spawn_background_path_index(
        &mut self,
        source_id: String,
        epoch: u64,
        perm_epoch: u64,
        tip_oid: String,
        repo: Repository,
        shared_coverage: Arc<RwLock<IndexCoverage>>,
        cancel: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (progress_tx, progress_rx) = mpsc::sync_channel::<IndexCoverage>(1);
        let done_flag = Arc::new(AtomicBool::new(false));

        // Coalesced UI progress drain: updates honest coverage indicator without calling refresh_search per batch.
        let src_progress = source_id.clone();
        let tip_progress = tip_oid.clone();
        let cancel_progress = cancel.clone();
        let done_progress = done_flag.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(PATH_PROGRESS_POLL_MS))
                    .await;
                let mut latest: Option<IndexCoverage> = None;
                while let Ok(cov) = progress_rx.try_recv() {
                    latest = Some(cov);
                }
                let finished = done_progress.load(Ordering::Relaxed);
                if let Some(cov) = latest {
                    let ok = this.update_in(cx, |app, _window, cx| {
                        if cancel_progress.load(Ordering::Relaxed)
                            || !app.git.local_epoch_matches(
                                &src_progress,
                                epoch,
                                perm_epoch,
                                &tip_progress,
                            )
                        {
                            return false;
                        }
                        app.git
                            .path_index_coverage
                            .insert(src_progress.clone(), cov);
                        cx.notify();
                        true
                    });
                    if !matches!(ok, Ok(true)) {
                        break;
                    }
                }
                if finished || cancel_progress.load(Ordering::Relaxed) {
                    break;
                }
            }
        })
        .detach();

        cx.spawn_in(window, async move |this, cx| {
            let cancel_bg = cancel.clone();
            let tip_bg = tip_oid.clone();
            let shared_cov_bg = shared_coverage.clone();
            let done_bg = done_flag.clone();
            let result = cx
                .background_spawn(async move {
                    if cancel_bg.load(Ordering::Relaxed) {
                        done_bg.store(true, Ordering::Relaxed);
                        return None;
                    }
                    let res = repo
                        .index_paths_incremental(
                            &tip_bg,
                            PATH_INDEX_BATCH_SIZE,
                            &cancel_bg,
                            |cov| {
                                let mut snapshot_cov = cov.clone();
                                if let Ok(mut guard) = shared_cov_bg.write() {
                                    if snapshot_cov.total_commits.is_none() {
                                        snapshot_cov.total_commits = guard.total_commits;
                                    }
                                    *guard = snapshot_cov.clone();
                                }
                                let _ = progress_tx.try_send(snapshot_cov);
                                !cancel_bg.load(Ordering::Relaxed)
                            },
                        )
                        .ok();
                    done_bg.store(true, Ordering::Relaxed);
                    res
                })
                .await;

            let Some(built_index) = result else {
                return;
            };
            let _ = this.update_in(cx, |app, _window, cx| {
                if cancel.load(Ordering::Relaxed)
                    || !app
                        .git
                        .local_epoch_matches(&source_id, epoch, perm_epoch, &tip_oid)
                {
                    return;
                }
                let Some(snap_arc) = app.git.source_arc(&source_id) else {
                    return;
                };
                let mut coverage = built_index.coverage().clone();
                if coverage.total_commits.is_none() {
                    coverage.total_commits = Some(snap_arc.commits.len());
                }
                if let Ok(mut guard) = shared_coverage.write() {
                    *guard = coverage.clone();
                }
                let index_arc = Arc::new(built_index);
                app.git
                    .path_indexes
                    .insert(source_id.clone(), index_arc.clone());
                app.git
                    .path_index_coverage
                    .insert(source_id.clone(), coverage);

                let provider = Arc::new(LocalPathSearchProvider::with_shared_coverage(
                    snap_arc.clone(),
                    Some(index_arc.clone()),
                    shared_coverage,
                ));
                app.palette.register_extra_provider(provider, true);

                // Refresh active local path scope if this source is currently filtered by path.
                if app.git.location.source == source_id
                    && let Some(filter_path) = app.git.location.path.as_deref()
                {
                    let scoped = compute_scoped_oids_from_index(
                        &snap_arc,
                        &index_arc,
                        filter_path,
                        app.git.location.first_parent,
                    );
                    app.update_local_scope_status(&scoped);
                    app.git.scoped_oids = Some(Arc::new(scoped));
                }

                app.refresh_search(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn update_local_scope_status(&mut self, matching_oids: &BTreeSet<String>) {
        if let Some(sel_oid) = self.git.location.commit_oid()
            && !matching_oids.contains(sel_oid)
        {
            self.git.status_note =
                Some("Outside current history — selected commit did not touch this path.".into());
            self.git.refresh_outcome = Some(RefreshOutcome::OutsideCurrentHistory {
                key: self.git.location.key.clone(),
                verified_routes: vec!["Clear path filter".into()],
            });
        } else if matches!(
            self.git.refresh_outcome,
            Some(RefreshOutcome::OutsideCurrentHistory { .. })
        ) {
            self.git.status_note = None;
            self.git.refresh_outcome = None;
        }
    }

    /// Register and open the offline Zed example before replay (§1).
    pub fn open_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.active_popover = None;
        self.git.error = None;
        self.git.status_note = None;
        self.git.refresh_outcome = None;
        self.git.scoped_oids = None;

        let windows = example::windows(false);
        self.git
            .sources
            .retain(|s| !s.id.starts_with("zed-example:"));
        for snap in windows {
            self.git.revoked_sources.remove(&snap.id);
            self.git.sources.push(Arc::new(snap));
        }
        self.git.revoked_sources.remove("example:zed");
        self.git.example_loaded = true;
        self.git.example_replayed = false;

        let selection = self
            .git
            .source_arc("zed-example:selection")
            .or_else(|| self.git.sources.first().cloned());
        if let Some(snap) = selection {
            let key = commit_key(&snap.tip);
            let loc = Location::history(&snap.id, &key);
            let transition = if self.is_empty_initial_git_entry() {
                Transition::InPlace
            } else {
                Transition::Deliberate
            };
            self.commit_git_location(loc, transition, true, true, window, cx);
        }
        self.refresh_search(cx);
    }

    /// Advance the offline Zed example from `78edf1d` to `d5b6a7f`, preserving surviving selection (§1, §11).
    /// Never re-authorizes or re-opens a revoked example without an explicit user `open_example`.
    pub(crate) fn replay_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git.example_loaded || self.git.revoked_sources.contains("example:zed") {
            return;
        }
        self.apply_example_replay(true, window, cx);
    }

    /// Reset the offline Zed example back to pre-replay state (`78edf1d`, §1).
    /// Never re-authorizes or re-opens a revoked example without an explicit user `open_example`.
    pub(crate) fn reset_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git.example_loaded || self.git.revoked_sources.contains("example:zed") {
            return;
        }
        self.apply_example_replay(false, window, cx);
    }

    fn apply_example_replay(
        &mut self,
        replayed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.active_popover = None;
        if !self.git.example_loaded || self.git.revoked_sources.contains("example:zed") {
            return;
        }
        let prev_snap = self.git.source_arc(&self.git.location.source);
        let prev_camera = self.graph.camera(cx);
        let prev_anchor = self.inspector.anchor();

        let next_windows = example::windows(replayed);
        self.git
            .sources
            .retain(|s| !s.id.starts_with("zed-example:"));
        for snap in next_windows {
            if !self.git.is_source_revoked(&snap.id) {
                self.git.sources.push(Arc::new(snap));
            }
        }
        self.git.example_replayed = replayed;

        if self.git.is_example_source(&self.git.location.source)
            && let Some(updated) = self.git.source_arc(&self.git.location.source)
        {
            let ancestors = prev_snap
                .as_ref()
                .map(|s| collect_known_ancestors(s, &self.git.location.key))
                .unwrap_or_default();
            let outcome = resolve_refresh(
                &self.git.location.key,
                |k| updated.resolve(k).is_some(),
                Vec::new(),
                &ancestors,
                |k| updated.resolve(k).is_some(),
            );
            match outcome {
                RefreshOutcome::Preserved => {
                    self.git.status_note = None;
                    self.git.refresh_outcome = Some(RefreshOutcome::Preserved);
                    self.git.nav.update_current_in_place(|entry| {
                        entry.git = self.git.location.clone();
                        entry.camera = Some(to_camera_state(prev_camera));
                        entry.host_state.inspector_anchor = prev_anchor.clone();
                    });
                    self.graph
                        .sync(updated, &self.git.location, false, window, cx);
                    self.graph.restore(prev_camera, cx);
                    self.inspector.restore(&prev_anchor);
                }
                RefreshOutcome::Removed {
                    key,
                    nearest_ancestor,
                } => {
                    let fallback = nearest_ancestor
                        .clone()
                        .unwrap_or_else(|| commit_key(&updated.tip));
                    self.git.preview_state.clear();
                    self.git.preview = None;
                    self.git.comparison = None;
                    self.git.detailed_comparison = None;
                    self.git.location.key = fallback;
                    self.git.location.parent = None;
                    self.git.location.compare_base = None;
                    self.git.status_note = Some(format!(
                        "{key} is no longer in the example window after reset."
                    ));
                    self.git.refresh_outcome = Some(RefreshOutcome::Removed {
                        key,
                        nearest_ancestor,
                    });
                    self.graph
                        .sync(updated, &self.git.location, false, window, cx);
                    self.load_comparison(window, cx);
                }
                RefreshOutcome::OutsideCurrentHistory { .. } | RefreshOutcome::Revoked { .. } => {}
            }
        }
        self.refresh_search(cx);
        cx.notify();
    }

    /// Switch between Git and Compute features from the toolbar.
    pub(crate) fn set_feature(&mut self, git: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.git.active == git {
            return;
        }
        self.git.active_popover = None;
        self.snapshot_live_into_current(cx);
        self.git.active = git;
        if git {
            let next_entry = Entry {
                feature: Feature::Git,
                git: self.git.location.clone(),
                compute_key: None,
                compute_history: false,
                camera: Some(to_camera_state(self.graph.camera(cx))),
                focus: FocusTarget::GitCanvas,
                host_state: HostNavState {
                    inspector_anchor: self.inspector.anchor(),
                    compute: None,
                },
            };
            self.git.nav.navigate(next_entry, Transition::Deliberate);
            if let Some(snap) = self.git.source_arc(&self.git.location.source) {
                self.graph.sync(snap, &self.git.location, false, window, cx);
            }
            window.focus(&self.git_canvas_focus, cx);
        } else {
            let was_deferred = std::mem::replace(&mut self.git.defer_sample_compute, false);
            let compute_entry = self.capture_compute_entry(cx);
            self.git.nav.navigate(compute_entry, Transition::Deliberate);
            if was_deferred {
                self.refresh_search(cx);
            }
            self.recover_focus(window, cx);
        }
        cx.notify();
    }

    /// Validated jump from search, linked passage, or external host (§4, §5, §9).
    pub(crate) fn jump(
        &mut self,
        source: &str,
        key: &str,
        path: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(source_id) = self.git.resolve_source_id(source) else {
            return false;
        };
        let Some(snap) = self.git.source_arc(&source_id) else {
            return false;
        };

        let (resolved_key, target_lens, passage_id) =
            if let Some(ref_name) = key.strip_prefix("ref:") {
                let Some(git_ref) = snap.ref_by_name(ref_name) else {
                    return false;
                };
                (commit_key(&git_ref.target), Lens::Commits, None)
            } else if let Some(resolved) = snap.resolve(key) {
                match resolved {
                    ResolvedObject::Commit(commit) => (commit.stable_key(), Lens::Commits, None),
                    ResolvedObject::Evidence(ev) => {
                        (ev.id.clone(), Lens::Decisions, ev.passage.clone())
                    }
                    ResolvedObject::Passage(passage) => (
                        commit_key(&passage.oid),
                        Lens::Commits,
                        Some(passage.id.clone()),
                    ),
                }
            } else if let Some(commit) = snap.commit(key) {
                (commit.stable_key(), Lens::Commits, None)
            } else {
                return false;
            };

        self.git.active_popover = None;
        self.git.preview_state.clear();
        self.git.preview = None;
        self.git.error = None;
        self.git.status_note = None;
        self.git.refresh_outcome = None;

        let mut loc = if self.git.location.source == source_id {
            self.git.location.clone()
        } else {
            Location::default()
        };
        loc.source = source_id.clone();
        loc.key = resolved_key;
        loc.lens = target_lens;
        loc.tab = Tab::Details;
        loc.pinned = true;
        loc.parent = None;
        loc.compare_base = None;
        loc.passage = passage_id;
        loc.focus_target = FocusTarget::GitDetails;
        if let Some(p) = path {
            loc.path = Some(p.to_owned());
            loc.files_open = true;
            loc.expanded_files.insert(p.to_owned());
        } else if self.git.location.source != loc.source {
            loc.path = None;
            self.git.scoped_oids = None;
        }

        self.commit_git_location(loc, Transition::Deliberate, true, true, window, cx);
        if let Some(p) = path {
            self.recompute_local_path_scope(
                &source_id,
                p.to_owned(),
                self.git.location.first_parent,
                window,
                cx,
            );
        }
        true
    }

    /// Select an object in the active Git source: `details = false` scrubs History; `details = true` activates Details.
    pub(crate) fn select_git(
        &mut self,
        key: &str,
        details: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snap) = self.git.source_arc(&self.git.location.source) else {
            return;
        };
        let normalized_key = match snap.resolve(key) {
            Some(ResolvedObject::Commit(c)) => c.stable_key(),
            Some(ResolvedObject::Evidence(e)) => e.id.clone(),
            Some(ResolvedObject::Passage(p)) => commit_key(&p.oid),
            None => return,
        };

        if details {
            let now_ms = self.git.now_ms();
            if !self
                .git
                .activation_guard
                .should_activate(&normalized_key, now_ms)
            {
                return;
            }
            self.git.preview_state.clear();
            self.git.preview = None;
            let mut loc = self.git.location.clone();
            loc.key = normalized_key;
            loc.tab = Tab::Details;
            loc.pinned = true;
            loc.parent = None;
            loc.compare_base = None;
            loc.focus_target = FocusTarget::GitDetails;
            self.commit_git_location(loc, Transition::Deliberate, true, false, window, cx);
        } else {
            if self.git.location.key == normalized_key && self.git.location.tab == Tab::History {
                return;
            }
            let mut loc = self.git.location.clone();
            loc.key = normalized_key;
            loc.tab = Tab::History;
            loc.parent = None;
            loc.compare_base = None;
            loc.focus_target = FocusTarget::GitHistory;
            self.commit_git_location(loc, Transition::Scrub, false, false, window, cx);
        }
    }

    /// Switch the right-hand inspector tab between History and Details (§3, §4).
    pub(crate) fn git_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git.active || self.git.location.tab == tab {
            return;
        }
        let mut loc = self.git.location.clone();
        loc.tab = tab;
        if tab == Tab::Details {
            loc.pinned = true;
            loc.focus_target = FocusTarget::GitDetails;
        } else {
            loc.focus_target = FocusTarget::GitHistory;
        }
        let reveal_history = tab == Tab::History;
        self.commit_git_location(
            loc,
            Transition::Deliberate,
            false,
            reveal_history,
            window,
            cx,
        );
    }

    /// Switch canvas lens between Commits and Decisions independently of the drawer tab (§3).
    pub(crate) fn git_lens(&mut self, lens: Lens, window: &mut Window, cx: &mut Context<Self>) {
        if !self.git.active || self.git.location.lens == lens {
            return;
        }
        let mut loc = self.git.location.clone();
        loc.lens = lens;
        self.commit_git_location(loc, Transition::Deliberate, false, true, window, cx);
    }

    /// Select a merge comparison parent raw OID (§3, §8).
    pub(crate) fn git_parent(&mut self, parent: &str, window: &mut Window, cx: &mut Context<Self>) {
        let next = (!parent.is_empty()).then(|| parent.to_owned());
        if self.git.location.parent == next && self.git.location.compare_base.is_none() {
            return;
        }
        self.git.location.parent = next;
        self.git.location.compare_base = None;
        self.git.patch_limit_bytes = INITIAL_PATCH_BYTES;
        self.git.nav.update_current_in_place(|entry| {
            entry.git.parent = self.git.location.parent.clone();
            entry.git.compare_base = None;
        });
        self.load_comparison(window, cx);
        cx.notify();
    }

    /// Explicit two-revision comparison against the currently selected commit (§8).
    pub(crate) fn git_compare_revisions(
        &mut self,
        base: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.active_popover = None;
        self.git.location.compare_base = base.filter(|s| !s.is_empty());
        self.git.patch_limit_bytes = INITIAL_PATCH_BYTES;
        self.git.nav.update_current_in_place(|entry| {
            entry.git.compare_base = self.git.location.compare_base.clone();
        });
        self.load_comparison(window, cx);
        cx.notify();
    }

    /// Change first-parent and literal file-path filter scope (§3, §8).
    /// Uses full `PathIndex` or uncapped `commits_touching_path` against the immutable tip OID.
    pub(crate) fn git_scope(
        &mut self,
        first_parent: bool,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.active_popover = None;
        let path = path.filter(|p| !p.trim().is_empty());
        if self.git.location.first_parent == first_parent && self.git.location.path == path {
            return;
        }
        let mut loc = self.git.location.clone();
        loc.first_parent = first_parent;
        loc.path = path.clone();

        let source_id = loc.source.clone();
        if path.is_none() {
            self.git.scoped_oids = None;
            if matches!(
                self.git.refresh_outcome,
                Some(RefreshOutcome::OutsideCurrentHistory { .. })
            ) {
                self.git.status_note = None;
                self.git.refresh_outcome = None;
            }
        }
        self.commit_git_location(loc, Transition::Deliberate, false, true, window, cx);

        if let Some(filter_path) = path {
            self.recompute_local_path_scope(&source_id, filter_path, first_parent, window, cx);
        }
    }

    fn recompute_local_path_scope(
        &mut self,
        source_id: &str,
        filter_path: String,
        first_parent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(local) = self.git.local_repos.get(source_id) else {
            return;
        };
        let Some(snap_arc) = self.git.source_arc(source_id) else {
            return;
        };

        // Fast path: full `PathIndex` already built for this epoch/tip.
        if let Some(path_idx) = self.git.path_indexes.get(source_id)
            && path_idx.coverage().complete
        {
            let scoped =
                compute_scoped_oids_from_index(&snap_arc, path_idx, &filter_path, first_parent);
            self.update_local_scope_status(&scoped);
            self.git.scoped_oids = Some(Arc::new(scoped));
            cx.notify();
            return;
        }

        // Uncapped background `git rev-list` against the immutable tip OID (no 500-row limit).
        let repo = local.repo.clone();
        let tip_oid = local.immutable_tip.clone();
        let epoch = local.epoch;
        let perm_epoch = self.git.request_gate.permission_epoch();
        let cancel = local.cancel.clone();
        let src_id = source_id.to_owned();
        let expected_path = filter_path.clone();

        cx.spawn_in(window, async move |this, cx| {
            let matching = cx
                .background_spawn(async move {
                    if tip_oid.is_empty() || cancel.load(Ordering::Relaxed) {
                        return Ok(Vec::new());
                    }
                    repo.commits_touching_path(&tip_oid, &filter_path, first_parent, None)
                })
                .await;
            let _ = this.update_in(cx, |app, _window, cx| {
                let Some(entry) = app.git.local_repos.get(&src_id) else {
                    return;
                };
                if entry.epoch != epoch
                    || app.git.request_gate.permission_epoch() != perm_epoch
                    || app.git.is_source_revoked(&src_id)
                    || app.git.location.source != src_id
                    || app.git.location.path.as_deref() != Some(expected_path.as_str())
                    || app.git.location.first_parent != first_parent
                {
                    return;
                }
                if let Ok(oids) = matching {
                    let set: BTreeSet<String> = oids.into_iter().collect();
                    app.update_local_scope_status(&set);
                    app.git.scoped_oids = Some(Arc::new(set));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Incrementally expand the byte cap for a truncated local diff (§8).
    pub(crate) fn git_more_patch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.patch_limit_bytes =
            (self.git.patch_limit_bytes + PATCH_INCREMENT_BYTES).min(MAX_PATCH_BYTES);
        self.load_comparison(window, cx);
    }

    /// Toggle the changed-files disclosure group in place without pushing a Back entry (§4).
    pub(crate) fn git_toggle_files(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.git.location.files_open = !self.git.location.files_open;
        let open = self.git.location.files_open;
        self.git.nav.update_current_in_place(|entry| {
            entry.git.files_open = open;
        });
        cx.notify();
    }

    /// Toggle an individual changed file's diff disclosure in place without pushing a Back entry (§4).
    pub(crate) fn git_toggle_file(
        &mut self,
        path: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.git.location.expanded_files.remove(path) {
            self.git.location.expanded_files.insert(path.to_owned());
        }
        let expanded = self.git.location.expanded_files.clone();
        self.git.nav.update_current_in_place(|entry| {
            entry.git.expanded_files = expanded;
        });
        cx.notify();
    }

    /// Switch the active ref of a local Git repository without touching HEAD or the working tree (§8).
    pub(crate) fn git_select_ref(
        &mut self,
        source_id: &str,
        ref_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.active_popover = None;
        let Some(local) = self.git.local_repos.get(source_id) else {
            return;
        };
        let repo = local.repo.clone();
        let source_id = source_id.to_owned();
        let ref_name = ref_name.to_owned();
        let first_parent = self.git.location.first_parent;
        let Some((epoch, cancel)) = self.git.bump_local_epoch(&source_id) else {
            return;
        };
        self.git.loading = true;
        self.git.error = None;
        let token = self
            .git
            .request_gate
            .issue(source_id.clone(), format!("ref:{ref_name}"), None);
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let ref_arg = ref_name.clone();
            let result = cx
                .background_spawn(async move {
                    let options = WalkOptions {
                        limit: Some(INITIAL_COMMIT_LIMIT),
                        first_parent_only: first_parent,
                        ..WalkOptions::default()
                    };
                    repo.snapshot_with_options(Some(&ref_arg), &options)
                        .map(|snap| (repo, snap))
                })
                .await;
            let _ = this.update_in(cx, |app, window, cx| {
                if !app.git.request_gate.accepts(&token)
                    || cancel.load(Ordering::Relaxed)
                    || app
                        .git
                        .local_repos
                        .get(&source_id)
                        .is_none_or(|e| e.epoch != epoch)
                {
                    return;
                }
                app.git.loading = false;
                match result {
                    Ok((repo, local_snap)) => {
                        let immutable_tip = local_snap.snapshot.tip.clone();
                        let tip_key = commit_key(&immutable_tip);
                        let has_more = local_snap.has_more;
                        let mut snapshot = local_snap.snapshot;
                        if let Some(prev_snap) = app.git.source_arc(&source_id) {
                            preserve_imported_evidence(&mut snapshot, &prev_snap);
                        }
                        let snap_arc = Arc::new(snapshot);
                        app.git.upsert_source(snap_arc);
                        app.git.path_indexes.remove(&source_id);
                        app.git.path_index_coverage.remove(&source_id);
                        app.git.scoped_oids = None;
                        if let Some(entry) = app.git.local_repos.get_mut(&source_id) {
                            entry.head_state = Some(local_snap.head_state);
                            entry.local_refs = local_snap.local_refs;
                            entry.has_more = has_more;
                            entry.shallow_roots = local_snap.shallow_roots;
                            entry.selected_ref = Some(ref_name);
                            entry.immutable_tip = immutable_tip.clone();
                        }
                        let loc = Location::history(&source_id, &tip_key);
                        app.commit_git_location(
                            loc,
                            Transition::Deliberate,
                            true,
                            true,
                            window,
                            cx,
                        );
                        app.refresh_search(cx);
                        app.schedule_local_background_indexing_after_frame(
                            source_id,
                            epoch,
                            immutable_tip,
                            repo,
                            has_more,
                            cancel,
                            window,
                            cx,
                        );
                    }
                    Err(err) => {
                        app.git.error = Some(err.recovery_message());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Switch active open Git source or example window.
    pub(crate) fn git_switch_source(
        &mut self,
        source_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.active_popover = None;
        let Some(resolved_id) = self.git.resolve_source_id(source_id) else {
            return;
        };
        let Some(snap) = self.git.source_arc(&resolved_id) else {
            return;
        };
        let key = if snap.tip.is_empty() {
            String::new()
        } else {
            commit_key(&snap.tip)
        };
        self.git.scoped_oids = None;
        let loc = Location::history(&resolved_id, &key);
        self.commit_git_location(loc, Transition::Deliberate, true, true, window, cx);
    }

    /// Explicit refresh for the active local repository: loads full ancestry on change,
    /// preserves imported evidence and the latest user selection/camera/inspector anchor (§4, §8).
    pub(crate) fn git_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.active_popover = None;
        let source_id = self.git.location.source.clone();
        let Some(local) = self.git.local_repos.get(&source_id) else {
            return;
        };
        let Some(previous) = self.git.source_arc(&source_id) else {
            return;
        };
        let repo = local.repo.clone();
        let selected_ref = local.selected_ref.clone();
        let expected_epoch = local.epoch;
        let perm_epoch = self.git.request_gate.permission_epoch();
        let cancel_at_start = local.cancel.clone();
        self.git.loading = true;
        self.git.error = None;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let prev_bg = previous.clone();
            let result = cx
                .background_spawn(async move {
                    // Load full reachable ancestry (`limit: None`) when changed so older selections
                    // beyond `INITIAL_COMMIT_LIMIT` are never falsely marked removed.
                    let refreshed = repo.refresh(&prev_bg, selected_ref.as_deref(), None)?;
                    let refs = repo.refs().unwrap_or_default();
                    let head = repo.head_state().ok();
                    Ok::<_, gpui_graph_history::local::LocalError>((repo, refreshed, refs, head))
                })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                // Reject stale refresh if source was revoked, reopened, switched refs, or refreshed again.
                if cancel_at_start.load(Ordering::Relaxed)
                    || app.git.request_gate.permission_epoch() != perm_epoch
                    || app.git.is_source_revoked(&source_id)
                    || app
                        .git
                        .local_repos
                        .get(&source_id)
                        .is_none_or(|e| e.epoch != expected_epoch)
                {
                    return;
                }
                app.git.loading = false;
                match result {
                    Ok((repo, refreshed, local_refs, head_state)) => {
                        if let Some(entry) = app.git.local_repos.get_mut(&source_id) {
                            entry.local_refs = local_refs;
                            entry.head_state = head_state;
                        }
                        if refreshed.unchanged {
                            cx.notify();
                            return;
                        }

                        // Preserve any imported evidence/links/passages from the latest snapshot.
                        let mut updated_snap = refreshed.snapshot;
                        if let Some(latest_prev) = app.git.source_arc(&source_id) {
                            preserve_imported_evidence(&mut updated_snap, &latest_prev);
                        }
                        let new_tip = updated_snap.tip.clone();
                        let updated = Arc::new(updated_snap);
                        app.git.upsert_source(updated.clone());

                        // Bump per-source epoch to invalidate any pre-refresh full-load or PathIndex tasks.
                        let Some((new_epoch, new_cancel)) = app.git.bump_local_epoch(&source_id)
                        else {
                            return;
                        };
                        if let Some(entry) = app.git.local_repos.get_mut(&source_id) {
                            entry.immutable_tip = new_tip.clone();
                            entry.has_more = false;
                        }
                        app.git.path_indexes.remove(&source_id);
                        app.git.path_index_coverage.remove(&source_id);

                        // Capture the LATEST user selection, camera, and inspector anchor (a newer
                        // user selection arriving during the reload always wins, §4).
                        if app.git.location.source == source_id {
                            let latest_key = app.git.location.key.clone();
                            let latest_camera = app.graph.camera(cx);
                            let latest_anchor = app.inspector.anchor();
                            let ancestors = collect_known_ancestors(&previous, &latest_key);
                            let other_routes: Vec<String> = app
                                .git
                                .sources
                                .iter()
                                .filter(|s| s.id != source_id && s.resolve(&latest_key).is_some())
                                .map(|s| s.id.clone())
                                .collect();
                            let outcome = resolve_refresh(
                                &latest_key,
                                |k| updated.resolve(k).is_some(),
                                other_routes,
                                &ancestors,
                                |k| updated.resolve(k).is_some(),
                            );

                            match &outcome {
                                RefreshOutcome::Preserved => {
                                    app.git.status_note = None;
                                    app.git.nav.update_current_in_place(|entry| {
                                        entry.git = app.git.location.clone();
                                        entry.camera = Some(to_camera_state(latest_camera));
                                        entry.host_state.inspector_anchor = latest_anchor.clone();
                                    });
                                    app.graph
                                        .sync(updated, &app.git.location, false, window, cx);
                                    app.graph.restore(latest_camera, cx);
                                    app.inspector.restore(&latest_anchor);
                                }
                                RefreshOutcome::OutsideCurrentHistory { key, .. } => {
                                    app.git.status_note = Some(format!(
                                        "Outside current history — {key} is no longer on this ref."
                                    ));
                                    app.graph
                                        .sync(updated, &app.git.location, false, window, cx);
                                }
                                RefreshOutcome::Removed {
                                    key,
                                    nearest_ancestor,
                                } => {
                                    app.git.preview_state.clear();
                                    app.git.preview = None;
                                    app.git.comparison = None;
                                    app.git.detailed_comparison = None;
                                    app.git.status_note = Some(match nearest_ancestor {
                                        Some(anc) => format!(
                                            "{key} was removed after refresh. Nearest surviving ancestor: {anc}."
                                        ),
                                        None => format!("{key} was removed after refresh."),
                                    });
                                    app.graph
                                        .sync(updated, &app.git.location, false, window, cx);
                                }
                                RefreshOutcome::Revoked { .. } => {}
                            }
                            app.git.refresh_outcome = Some(outcome);
                        }

                        // Kick off fresh background PathIndex for the new immutable tip.
                        app.start_local_background_indexing(
                            source_id,
                            new_epoch,
                            new_tip,
                            repo,
                            false,
                            new_cancel,
                            window,
                            cx,
                        );
                        app.refresh_search(cx);
                        cx.notify();
                    }
                    Err(err) => {
                        app.git.error = Some(err.recovery_message());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Validate and import local evidence JSON into the active Git source (§7).
    pub(crate) fn git_import_evidence(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        self.git.active_popover = None;
        let meta =
            std::fs::metadata(&path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        if meta.len() > MAX_EVIDENCE_IMPORT_BYTES {
            return Err("Evidence file exceeds the 16 MiB safety limit.".into());
        }
        let json = std::fs::read_to_string(&path)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        let Some(current) = self.git.source().cloned() else {
            return Err("Open a Git repository or example before importing evidence.".into());
        };
        let imported = model::parse_and_validate_local_evidence_import(&json, &current)
            .map_err(|e| e.to_string())?;
        let count = imported.evidence.len();
        let mut updated = current;
        model::apply_imported_evidence(&mut updated, imported).map_err(|e| e.to_string())?;
        let source_id = updated.id.clone();
        let arc = Arc::new(updated);
        self.git.upsert_source(arc.clone());

        // Bump per-source epoch if local so older background tasks cannot overwrite imported evidence.
        if let Some((new_epoch, new_cancel)) = self.git.bump_local_epoch(&source_id)
            && let Some(entry) = self.git.local_repos.get(&source_id)
        {
            let repo = entry.repo.clone();
            let tip = entry.immutable_tip.clone();
            let needs_full = entry.has_more;
            let needs_paths = !self
                .git
                .path_index_coverage
                .get(&source_id)
                .is_some_and(|c| c.complete);
            if needs_full || needs_paths {
                self.start_local_background_indexing(
                    source_id.clone(),
                    new_epoch,
                    tip,
                    repo,
                    needs_full,
                    new_cancel,
                    window,
                    cx,
                );
            } else if let (Some(idx), Some(cov)) = (
                self.git.path_indexes.get(&source_id).cloned(),
                self.git.path_index_coverage.get(&source_id).cloned(),
            ) {
                let provider = Arc::new(LocalPathSearchProvider::new(arc.clone(), Some(idx), cov));
                self.palette.register_extra_provider(provider, true);
            }
        }

        self.git.error = None;
        self.git.status_note = Some(format!("Imported {count} local evidence records."));
        self.graph.sync(arc, &self.git.location, false, window, cx);
        self.refresh_search(cx);
        cx.notify();
        Ok(count)
    }

    /// Revoke a source immediately: purge snapshots, path indexes, inspector caches,
    /// graph retained data, cached diffs, Back/Forward targets, and search rows (§4, Test H).
    /// Never auto-opens related example windows or any other source on revoke.
    pub(crate) fn git_revoke_source(
        &mut self,
        source_id: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        const ALL_EXAMPLE_IDS: [&str; 4] = [
            "zed-example:selection",
            "zed-example:receipts",
            "zed-example:highlights",
            "zed-example:clipboard",
        ];

        self.git.active_popover = None;
        let revoke_all_example = source_id == "example:zed";
        let mut affected_ids: BTreeSet<String> = BTreeSet::new();
        affected_ids.insert(source_id.to_owned());
        if revoke_all_example {
            for id in ALL_EXAMPLE_IDS {
                affected_ids.insert(id.to_owned());
            }
            for snap in &self.git.sources {
                if snap.id.starts_with("zed-example:") {
                    affected_ids.insert(snap.id.clone());
                }
            }
        }

        self.git.sources.retain(|s| !affected_ids.contains(&s.id));

        let no_examples_left = !self
            .git
            .sources
            .iter()
            .any(|s| s.id.starts_with("zed-example:"));
        if revoke_all_example || (source_id.starts_with("zed-example:") && no_examples_left) {
            affected_ids.insert("example:zed".to_owned());
            self.git.example_loaded = false;
            self.git.example_replayed = false;
        }

        // Invalidate ALL pending async reads, refreshes, comparisons, and indexing immediately.
        self.git.request_gate.revoke_permissions();
        self.git.preview_state.clear();
        self.git.preview = None;
        self.git.preview_task = None;

        for id in &affected_ids {
            self.git.revoked_sources.insert(id.clone());
            if let Some(local) = self.git.local_repos.remove(id) {
                local.cancel.store(true, Ordering::Relaxed);
            }
            self.git.path_indexes.remove(id);
            self.git.path_index_coverage.remove(id);
            self.palette
                .unregister_extra_provider(&local_path_provider_id(id));
            self.palette.revoke_source(id);
            self.inspector.purge_source(id);
            self.git.nav.purge_source(id);
        }

        let active_revoked = affected_ids.contains(&self.git.location.source)
            || (revoke_all_example && self.git.location.source.starts_with("zed-example:"));
        if active_revoked {
            self.git.comparison = None;
            self.git.detailed_comparison = None;
            self.git.scoped_oids = None;
            self.git.loading = false;
            self.git.refresh_outcome = Some(RefreshOutcome::Revoked {
                source: source_id.to_owned(),
            });
            self.git.status_note = Some(format!("Access to {source_id} was revoked and purged."));
            self.git.location = Location::default();
            self.git.nav.update_current_in_place(|entry| {
                if affected_ids.contains(&entry.git.source)
                    || (revoke_all_example && entry.git.source.starts_with("zed-example:"))
                {
                    entry.git = Location::default();
                    entry.host_state.inspector_anchor = inspector::Anchor::default();
                }
            });
            self.graph.clear(cx);
        } else if self.git.sources.is_empty() {
            self.graph.clear(cx);
        }

        self.refresh_search(cx);
        cx.notify();
    }

    /// Route an actual Compute search hit (`machine:<id>`, `run:<id>`, `build:<machine>/<id>`) without dispatching jobs (§5, §9).
    pub(crate) fn open_compute_hit(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        enum ComputeTarget {
            Machine(String),
            Run(String),
            Build(String, String),
        }

        let parsed = if let Some(id) = key.strip_prefix("machine:") {
            let exists = self.host.read(cx).fleet.machine(id).is_some();
            exists.then(|| ComputeTarget::Machine(id.to_owned()))
        } else if let Some(id) = key.strip_prefix("run:") {
            let exists = self.host.read(cx).fleet.run(id).is_some();
            exists.then(|| ComputeTarget::Run(id.to_owned()))
        } else if let Some(rest) = key.strip_prefix("build:") {
            rest.split_once('/').and_then(|(machine_id, build_id)| {
                let host = self.host.read(cx);
                let has_machine = host.fleet.machine(machine_id).is_some();
                let has_build = host
                    .fleet
                    .builds_on(machine_id)
                    .builds()
                    .iter()
                    .any(|b| b.id == build_id);
                (has_machine && has_build)
                    .then(|| ComputeTarget::Build(machine_id.to_owned(), build_id.to_owned()))
            })
        } else {
            None
        };

        let Some(target) = parsed else {
            return false;
        };

        self.git.active_popover = None;
        self.snapshot_live_into_current(cx);

        self.git.active = false;
        self.project(false, window, cx);

        match target {
            ComputeTarget::Machine(id) => {
                self.host
                    .update(cx, |host, cx| host.open(View::Machine(id), cx));
            }
            ComputeTarget::Run(id) => {
                self.host
                    .update(cx, |host, cx| host.open(View::Run(id), cx));
            }
            ComputeTarget::Build(machine_id, build_id) => {
                self.host.update(cx, |host, cx| {
                    host.open(View::Fleet, cx);
                    if host.open_queue(&machine_id).is_none() {
                        host.toggle_queue(&machine_id, cx);
                    }
                    if let Some(card) = host
                        .placement_of(Subject::Build(machine_id.clone(), build_id.clone()))
                        .cloned()
                    {
                        host.select_placement(Some(card), cx);
                    } else if let Some(card) =
                        host.placement_of(Subject::Machine(machine_id)).cloned()
                    {
                        host.select_placement(Some(card), cx);
                    }
                });
            }
        }

        let mut compute_entry = self.capture_compute_entry(cx);
        compute_entry.compute_key = Some(key.to_owned());
        self.git.nav.navigate(compute_entry, Transition::Deliberate);
        self.recover_focus(window, cx);
        cx.notify();
        true
    }

    /// Handle events emitted by `GitGraph` (click activation, ~200 ms hover preview, range expand).
    pub(crate) fn graph_event(
        &mut self,
        event: &GraphEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            GraphEvent::Activate(key) => {
                self.git.preview_task = None;
                self.git.preview_state.clear();
                self.git.preview = None;
                self.select_git(key, true, window, cx);
            }
            GraphEvent::Preview(Some(key)) => {
                let now_ms = self.git.now_ms();
                self.git.preview_state.begin_hover(key.clone(), now_ms);
                let pending_key = key.clone();
                self.git.preview_task = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(PREVIEW_DELAY_MS))
                        .await;
                    let _ = this.update_in(cx, |app, _window, cx| {
                        if app.git.preview_state.commit_if_pending(&pending_key) {
                            let (effective, is_preview) = app.git.active_display_key();
                            app.git.preview = is_preview.then(|| effective.to_owned());
                            cx.notify();
                        }
                    });
                }));
            }
            GraphEvent::Preview(None) => {
                self.git.preview_task = None;
                if self.git.preview_state.clear() || self.git.preview.is_some() {
                    self.git.preview = None;
                    cx.notify();
                }
            }
            GraphEvent::Expand(range_id) => {
                if !self.git.location.expanded_ranges.remove(range_id) {
                    self.git.location.expanded_ranges.insert(range_id.clone());
                }
                let ranges = self.git.location.expanded_ranges.clone();
                self.git.nav.update_current_in_place(|entry| {
                    entry.git.expanded_ranges = ranges;
                });
                if let Some(snap) = self.git.source_arc(&self.git.location.source) {
                    let camera = self.graph.camera(cx);
                    self.graph.sync(snap, &self.git.location, false, window, cx);
                    self.graph.restore(camera, cx);
                }
                cx.notify();
            }
        }
    }

    /// Navigate Back, restoring cross-feature and intra-Git camera, disclosures, and inspector anchor (§4).
    pub(crate) fn navigate_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.git.nav.can_go_back() {
            return false;
        }
        let live_snapshot = self.capture_live_host_state(cx);
        let live_camera = self.capture_live_camera(cx);
        let Some(target) = self
            .git
            .nav
            .go_back(|entry| {
                entry.camera = Some(live_camera);
                entry.host_state = live_snapshot;
                if entry.feature == Feature::Git {
                    entry.git = self.git.location.clone();
                }
            })
            .cloned()
        else {
            return false;
        };
        self.restore_entry(&target, window, cx);
        true
    }

    /// Navigate Forward, restoring the saved location cleanly (§4).
    pub(crate) fn navigate_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.git.nav.can_go_forward() {
            return false;
        }
        let live_snapshot = self.capture_live_host_state(cx);
        let live_camera = self.capture_live_camera(cx);
        let Some(target) = self
            .git
            .nav
            .go_forward(|entry| {
                entry.camera = Some(live_camera);
                entry.host_state = live_snapshot;
                if entry.feature == Feature::Git {
                    entry.git = self.git.location.clone();
                }
            })
            .cloned()
        else {
            return false;
        };
        self.restore_entry(&target, window, cx);
        true
    }

    #[cfg(test)]
    pub(crate) fn back_len(&self) -> usize {
        self.git.nav.back_len()
    }

    pub(crate) fn forward_len(&self) -> usize {
        self.git.nav.forward_len()
    }

    /// Step through History rows with ↑ / ↓ (`-1` = older/up, `+1` = newer/down).
    /// Only steps while History tab is active so Details scrolling/reading is never hijacked (§4).
    pub(crate) fn git_step_history(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.git.active || self.git.location.tab != Tab::History {
            return;
        }
        let rows = self.graph.rows();
        if rows.is_empty() {
            return;
        }
        let current_idx = rows
            .iter()
            .position(|k| k == &self.git.location.key)
            .unwrap_or(rows.len().saturating_sub(1));
        let next_idx = if delta < 0 {
            current_idx.saturating_sub(delta.unsigned_abs())
        } else {
            (current_idx + delta as usize).min(rows.len() - 1)
        };
        if let Some(next_key) = rows.get(next_idx).cloned() {
            self.select_git(&next_key, false, window, cx);
            self.inspector.reveal(&rows, &next_key);
        }
    }

    /// Walk commit lineage horizontally with ← (older/parent) / → (newer/child).
    pub(crate) fn git_step_lineage(
        &mut self,
        older: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.git.active {
            return;
        }
        let Some(snap) = self.git.source_arc(&self.git.location.source) else {
            return;
        };
        let Some(oid) = self.git.location.commit_oid().map(str::to_owned) else {
            return;
        };
        let next_oid = if older {
            self.git
                .location
                .parent
                .as_deref()
                .filter(|p| snap.commit(p).is_some())
                .map(str::to_owned)
                .or_else(|| {
                    snap.commit(&oid)
                        .and_then(|c| c.first_parent())
                        .filter(|p| snap.commit(p).is_some())
                        .map(str::to_owned)
                })
        } else {
            let children = snap.children_of(&oid);
            children
                .iter()
                .find(|c| c.first_parent() == Some(oid.as_str()))
                .or_else(|| children.first())
                .map(|c| c.oid.clone())
        };
        if let Some(target_oid) = next_oid {
            let key = commit_key(&target_oid);
            let details = self.git.location.tab == Tab::Details;
            self.select_git(&key, details, window, cx);
        }
    }

    /// Prompt the user via native macOS directory chooser to open a local Git repository.
    pub(crate) fn prompt_open_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.active_popover = None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::from("Open Git Repository")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |app, window, cx| {
                    app.open_repository(path, window, cx);
                });
            }
        })
        .detach();
    }

    /// Prompt the user via native macOS file chooser to import local evidence JSON (§7).
    pub(crate) fn prompt_import_evidence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git.active_popover = None;
        let expected_source = self.git.location.source.clone();
        let perm_epoch = self.git.request_gate.permission_epoch();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from("Import Local Evidence JSON")),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |app, window, cx| {
                    if app.git.request_gate.permission_epoch() != perm_epoch
                        || app.git.location.source != expected_source
                        || app.git.is_source_revoked(&expected_source)
                    {
                        return;
                    }
                    if let Err(err) = app.git_import_evidence(path, window, cx) {
                        app.git.error = Some(err);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn commit_git_location(
        &mut self,
        loc: Location,
        transition: Transition,
        focus_graph: bool,
        reveal_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let live_state = self.capture_live_host_state(cx);
        let live_camera = self.capture_live_camera(cx);
        let prev_git_loc = self.git.location.clone();

        self.git.active = true;
        self.git.location = loc.clone();
        self.git.patch_limit_bytes = INITIAL_PATCH_BYTES;

        let next_entry = Entry {
            feature: Feature::Git,
            git: loc.clone(),
            compute_key: None,
            compute_history: false,
            camera: None,
            focus: loc.focus_target.clone(),
            host_state: HostNavState::default(),
        };
        self.git
            .nav
            .navigate_with_snapshot(next_entry, transition, |prev| {
                if prev.feature == Feature::Git {
                    prev.camera = Some(live_camera);
                    prev.host_state = live_state;
                    prev.git = prev_git_loc;
                } else if live_state.compute.is_some() {
                    // Only overwrite Compute snapshot when we actually captured from Compute mode
                    // (preserving pre-snapshotted Compute camera/view from `open_repository`).
                    prev.camera = Some(live_camera);
                    prev.host_state = live_state;
                }
            });

        if let Some(snap) = self.git.source_arc(&loc.source) {
            self.graph
                .sync(snap, &self.git.location, focus_graph, window, cx);
            if reveal_history || loc.tab == Tab::History {
                let rows = self.graph.rows();
                self.inspector.reveal(&rows, &self.git.location.key);
            }
        }
        self.load_comparison(window, cx);
        self.focus_git_target(&loc.focus_target, window, cx);
        cx.notify();
    }

    fn restore_entry(
        &mut self,
        entry: &Entry<HostNavState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.active_popover = None;
        self.git.preview_state.clear();
        self.git.preview = None;
        self.git.preview_task = None;

        match entry.feature {
            Feature::Git => {
                if self.git.resolve_source_id(&entry.git.source).is_none() {
                    self.git.location = Location::default();
                    self.git.comparison = None;
                    self.git.detailed_comparison = None;
                    self.git.scoped_oids = None;
                    self.graph.clear(cx);
                    return;
                }
                self.git.active = true;
                self.git.location = entry.git.clone();
                if let Some(snap) = self.git.source_arc(&self.git.location.source) {
                    self.graph.sync(snap, &self.git.location, false, window, cx);
                    if let Some(cam) = entry.camera {
                        self.graph.restore(from_camera_state(cam), cx);
                    }
                    self.inspector.restore(&entry.host_state.inspector_anchor);
                }
                if let Some(path) = self.git.location.path.clone() {
                    let src = self.git.location.source.clone();
                    let fp = self.git.location.first_parent;
                    self.recompute_local_path_scope(&src, path, fp, window, cx);
                } else {
                    self.git.scoped_oids = None;
                }
                self.load_comparison(window, cx);
                self.focus_git_target(&entry.focus, window, cx);
            }
            Feature::Compute => {
                self.git.active = false;
                if let Some(restore) = &entry.host_state.compute {
                    self.project(restore.in_history, window, cx);
                    let view = restore.view.clone();
                    self.host.update(cx, |host, cx| host.open(view, cx));
                    self.shown = restore.view.clone();
                    self.glide = None;
                    let transform = restore.camera;
                    let framed_in = restore.framed_in;
                    self.canvas.update(cx, |canvas, cx| match framed_in {
                        Some(size) => canvas.resume_framing(transform, size, cx),
                        None => canvas.set_transform(transform, cx),
                    });
                } else if let Some(cam) = entry.camera {
                    self.glide = None;
                    self.canvas.update(cx, |canvas, cx| {
                        canvas.set_transform(from_camera_state(cam), cx);
                    });
                }
                self.recover_focus(window, cx);
            }
        }
        cx.notify();
    }

    fn load_comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // History tab never displays diffs; skip spawning `git diff` during cold open or History scrubbing.
        if self.git.location.tab != Tab::Details {
            self.git.comparison = None;
            self.git.detailed_comparison = None;
            self.git.loading = false;
            return;
        }
        let source_id = self.git.location.source.clone();
        let key = self.git.location.key.clone();
        let parent = self.git.location.parent.clone();
        let compare_base = self.git.location.compare_base.clone();
        let gate_parent = compare_base.clone().or_else(|| parent.clone());
        let token = self
            .git
            .request_gate
            .issue(source_id.clone(), key.clone(), gate_parent);

        let Some(oid) = parse_commit_oid(&key).map(str::to_owned) else {
            self.git.comparison = None;
            self.git.detailed_comparison = None;
            self.git.loading = false;
            return;
        };

        if let Some(local) = self.git.local_repos.get(&source_id) {
            let repo = local.repo.clone();
            let max_bytes = self.git.patch_limit_bytes;
            self.git.loading = true;
            cx.notify();

            cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        if let Some(base) = compare_base {
                            repo.compare_revisions(&base, &oid, max_bytes)
                        } else {
                            repo.compare_detailed(&oid, parent.as_deref(), max_bytes)
                        }
                    })
                    .await;
                let _ = this.update_in(cx, |app, _window, cx| {
                    if !app.git.request_gate.accepts(&token) {
                        return;
                    }
                    app.git.loading = false;
                    match result {
                        Ok(detailed) => {
                            app.git.comparison = Some(Arc::new(detailed.comparison.clone()));
                            app.git.detailed_comparison = Some(Arc::new(detailed));
                        }
                        Err(err) => {
                            app.git.comparison = None;
                            app.git.detailed_comparison = None;
                            app.git.error = Some(err.recovery_message());
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }

        self.git.loading = false;
        self.git.detailed_comparison = None;
        self.git.comparison = self.git.source_arc(&source_id).and_then(|snap| {
            let commit = snap.commit(&oid)?;
            let comp = match parent.as_deref() {
                Some(p) => commit.comparison_for(p),
                None => commit.default_comparison(),
            }?;
            Some(Arc::new(comp.clone()))
        });
    }

    fn capture_live_camera(&self, cx: &App) -> CameraState {
        if self.git.active {
            to_camera_state(self.graph.camera(cx))
        } else {
            to_camera_state(self.camera(cx).transform)
        }
    }

    fn capture_live_host_state(&self, cx: &App) -> HostNavState {
        if self.git.active {
            HostNavState {
                inspector_anchor: self.inspector.anchor(),
                compute: None,
            }
        } else {
            let home = self.camera(cx);
            let host = self.host.read(cx);
            HostNavState {
                inspector_anchor: inspector::Anchor::default(),
                compute: Some(ComputeRestore {
                    view: host.view(),
                    in_history: host.history().is_some(),
                    camera: home.transform,
                    framed_in: home.framed_in,
                }),
            }
        }
    }

    fn capture_compute_entry(&self, cx: &App) -> Entry<HostNavState> {
        let host = self.host.read(cx);
        let compute_key = match host.view() {
            View::Machine(id) => Some(format!("machine:{id}")),
            View::Run(id) => Some(format!("run:{id}")),
            View::Fleet => None,
        };
        let home = self.camera(cx);
        Entry {
            feature: Feature::Compute,
            // Never retain sensitive private Git paths/OIDs inside Compute navigation entries (F5).
            git: Location::default(),
            compute_key,
            compute_history: host.history().is_some(),
            camera: Some(to_camera_state(home.transform)),
            focus: if host.view() == View::Fleet {
                FocusTarget::ComputeCanvas
            } else {
                FocusTarget::ComputePane
            },
            host_state: HostNavState {
                inspector_anchor: inspector::Anchor::default(),
                compute: Some(ComputeRestore {
                    view: host.view(),
                    in_history: host.history().is_some(),
                    camera: home.transform,
                    framed_in: home.framed_in,
                }),
            },
        }
    }

    fn snapshot_live_into_current(&mut self, cx: &App) {
        let live_state = self.capture_live_host_state(cx);
        let live_camera = self.capture_live_camera(cx);
        let git_loc = self.git.location.clone();
        self.git.nav.update_current_in_place(|entry| {
            entry.camera = Some(live_camera);
            entry.host_state = live_state;
            if entry.feature == Feature::Git {
                entry.git = git_loc;
            }
        });
    }

    fn focus_git_target(&self, target: &FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            FocusTarget::GitHistory => {
                window.focus(self.inspector.history_focus(), cx);
            }
            FocusTarget::GitDetails => {
                window.focus(self.inspector.details_focus(), cx);
            }
            _ => {
                window.focus(&self.git_canvas_focus, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, TestAppContext, WindowBounds, WindowOptions, px, size};

    use super::*;
    use crate::app::{FleetApp, bind_keys};
    use crate::fixture;

    #[gpui_kit::test]
    fn revoke_purges_inspector_graph_nav_and_never_auto_opens_related_examples(
        cx: &mut TestAppContext,
    ) {
        let opening = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fixture::fleet(), window, cx);
                    app.real_time = false;
                    app
                })
            })
        });
        let (window, app) = cx
            .foreground_executor()
            .block_test(opening)
            .expect("open window");

        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_example(window, cx);
                assert!(app.git.example_loaded);
                assert_eq!(app.git.location.source, "zed-example:selection");
                assert!(!app.graph.rows().is_empty());

                // Jump to a shipped commit so Back stack holds selection entries.
                assert!(app.jump(
                    "zed-example:selection",
                    "commit:9bf75d543485f1778362fedf27faf245146da531",
                    None,
                    window,
                    cx,
                ));
                assert!(app.back_len() >= 1);

                // Capture a request token prior to revocation.
                let pre_revoke_token = app.git.request_gate.issue(
                    "zed-example:selection",
                    "commit:9bf75d543485f1778362fedf27faf245146da531",
                    None,
                );
                assert!(app.git.request_gate.accepts(&pre_revoke_token));

                // Revoke ONLY `zed-example:selection`: must NOT auto-open `receipts`/`highlights`/`clipboard`!
                app.git_revoke_source("zed-example:selection", window, cx);
                assert!(
                    app.git.location.source.is_empty(),
                    "must not auto-open another related example window on revoke"
                );
                assert!(app.git.location.key.is_empty());
                assert!(app.graph.rows().is_empty());
                assert_eq!(app.graph.mounted(), 0);
                assert!(!app.git.request_gate.accepts(&pre_revoke_token));
                assert!(!app.jump(
                    "zed-example:selection",
                    "commit:9bf75d543485f1778362fedf27faf245146da531",
                    None,
                    window,
                    cx,
                ));

                // Replay must NOT silently re-authorize the revoked selection window.
                app.replay_example(window, cx);
                assert!(
                    !app.git
                        .sources
                        .iter()
                        .any(|s| s.id == "zed-example:selection"),
                    "replay must never re-authorize a revoked window"
                );

                // Revoke the entire example source: all windows purged, replay/reset are no-ops.
                app.git_revoke_source("example:zed", window, cx);
                assert!(!app.git.example_loaded);
                assert!(app.git.sources.is_empty());
                assert!(app.graph.rows().is_empty());
                assert_eq!(app.graph.mounted(), 0);

                app.replay_example(window, cx);
                app.reset_example(window, cx);
                assert!(!app.git.example_loaded);
                assert!(app.git.sources.is_empty());

                // Explicit user reopen cleanly re-authorizes, while pre-revoke token stays rejected.
                app.open_example(window, cx);
                assert!(app.git.example_loaded);
                assert_eq!(app.git.location.source, "zed-example:selection");
                assert!(!app.git.request_gate.accepts(&pre_revoke_token));

                // Defer sample Compute flag starts Git active and clears on explicit transition to Compute.
                app.defer_sample_compute();
                assert!(app.git.defer_sample_compute);
                assert!(app.git.active);
                app.set_feature(false, window, cx);
                assert!(!app.git.defer_sample_compute);
                assert!(!app.git.active);
            });
        })
        .expect("window update");
    }

    #[gpui_kit::test]
    fn compact_and_min_width_git_toolbar_controls_fit_without_clipping(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        for (w, h) in [(940.0_f32, 640.0_f32), (860.0_f32, 560.0_f32)] {
            let opening = cx.update(|cx| {
                gpui_kit::init(cx);
                bind_keys(cx);
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(w), px(h)),
                    ))),
                    ..Default::default()
                };
                gpui_kit::open_window(options, cx, |window, cx| {
                    cx.new(|cx| {
                        let mut app = FleetApp::new(fixture::fleet(), window, cx);
                        app.real_time = false;
                        app.open_example(window, cx);
                        app
                    })
                })
            });
            let (window, _) = cx
                .foreground_executor()
                .block_test(opening)
                .expect("open compact window");

            cx.update_window(window, |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
                for id in [
                    "git-mode",
                    "compute-mode",
                    "git-source-menu",
                    "git-commits",
                    "git-decisions",
                    "git-replay",
                    "git-overflow",
                    "universal-search",
                    "gwb-zoom-out",
                    "gwb-zoom-reset",
                    "gwb-zoom-in",
                ] {
                    let bounds = window.find(id).bounds();
                    let right = f32::from(bounds.right());
                    assert!(
                        right <= w + 0.5,
                        "toolbar control `{id}` clipped at {w}x{h}: right={right:.1} > {w}"
                    );
                    assert!(
                        f32::from(bounds.size.width) >= 18.0,
                        "toolbar control `{id}` collapsed too small at {w}x{h}: width={:?}",
                        bounds.size.width
                    );
                }
            })
            .expect("verify toolbar bounds");
        }
    }

    #[gpui_kit::test]
    fn open_repo_preserves_compute_back_avoids_cli_back_and_isolates_search_keys(
        cx: &mut TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use std::process::Command;

        let tmp = tempfile::tempdir().expect("tempdir");
        let run_git = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .current_dir(tmp.path())
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "tester@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "tester@example.com")
                .output()
                .expect("git runs");
            assert!(out.status.success());
        };
        run_git(&["init", "-b", "main"]);
        std::fs::write(tmp.path().join("README.md"), "hello\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "Initial commit"]);

        // 1. CLI `--git <path>` launch (`defer_sample_compute` + `open_repository`) must NOT
        // fabricate a bogus empty Back entry.
        let cli_repo = tmp.path().to_path_buf();
        let cli_open = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fixture::fleet(), window, cx);
                    app.real_time = false;
                    app.defer_sample_compute();
                    app.open_repository(cli_repo, window, cx);
                    app
                })
            })
        });
        let (cli_win, cli_app) = cx
            .foreground_executor()
            .block_test(cli_open)
            .expect("open cli window");
        cx.run_until_parked();
        cx.update_window(cli_win, |_, window, cx| {
            window.render_frame(cx);
            let app = cli_app.read(cx);
            assert!(app.git.active);
            assert!(!app.git.location.source.is_empty());
            assert_eq!(app.back_len(), 0, "no fabricated initial CLI Back entry");
        })
        .expect("check cli window");

        // 2. Opening a repository from Compute preserves outgoing Compute view/camera on Back (F3),
        // Compute entries never retain private Git Location (F5), and Ctrl-P/B/J in Search never
        // mutate Compute behind Search (F2).
        let open = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fixture::fleet(), window, cx);
                    app.real_time = false;
                    app
                })
            })
        });
        let (win, app) = cx
            .foreground_executor()
            .block_test(open)
            .expect("open compute window");

        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            // Open Universal Search in Compute and press ctrl-p / ctrl-j / cmd-2: Compute must NOT mutate.
            window.press("cmd-k", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.focused(window, cx));
            window.press("ctrl-p", cx);
            window.press("ctrl-j", cx);
            window.press("cmd-2", cx);
            window.render_frame(cx);
            let host = app.read(cx).host().read(cx);
            assert!(
                host.preview().is_none(),
                "ctrl-p must not toggle preview while Search is focused"
            );
            assert_eq!(
                host.view(),
                View::Fleet,
                "ctrl-j must not jump Compute while Search is focused"
            );
            assert!(
                host.history().is_none(),
                "cmd-2 must not switch Compute while Search is focused"
            );
            window.press("escape", cx);
            window.render_frame(cx);

            // Open a machine with a distinct camera, then open local repo from Compute.
            let custom_cam = ViewportTransform::new(-42.0, 18.0, 0.92);
            app.update(cx, |app, cx| {
                app.host
                    .update(cx, |h, cx| h.open(View::Machine(fixture::MINI.into()), cx));
                app.canvas
                    .update(cx, |c, cx| c.set_transform(custom_cam, cx));
                app.glide = None;
                app.shown = View::Machine(fixture::MINI.into());
                app.open_repository(tmp.path().to_path_buf(), window, cx);
            });
        })
        .expect("setup compute before open_repository");

        cx.run_until_parked();
        cx.update_window(win, |_, window, cx| {
            window.render_frame(cx);
            assert!(app.read(cx).git.active);
            assert_eq!(app.read(cx).back_len(), 1);
            // Back restores Compute machine view and camera intact (F3), with empty git Location (F5).
            assert!(app.update(cx, |app, cx| app.navigate_back(window, cx)));
            window.render_frame(cx);
            let app_ref = app.read(cx);
            assert!(!app_ref.git.active);
            assert_eq!(
                app_ref.host.read(cx).view(),
                View::Machine(fixture::MINI.into())
            );
            assert_eq!(
                app_ref.canvas.read(cx).transform(),
                ViewportTransform::new(-42.0, 18.0, 0.92)
            );
            assert!(
                app_ref.git.nav.current().git.source.is_empty(),
                "Compute nav entry must not retain private Git source metadata"
            );
        })
        .expect("verify compute Back restoration");
    }

    #[gpui_kit::test]
    fn escape_in_compare_input_keeps_details_and_second_escape_switches_to_history(
        cx: &mut TestAppContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        use gpui_kit::component::input::InputState;
        use gpui_kit::{EntityInputHandler as _, Focusable as _, WeakEntity};

        let tracked_inputs: Rc<RefCell<Vec<WeakEntity<InputState>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let tracked_for_obs = Rc::clone(&tracked_inputs);

        let opening = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let sub = cx.observe_new::<InputState>(move |_, _, cx| {
                let mut list = tracked_for_obs.borrow_mut();
                list.retain(|weak| weak.upgrade().is_some());
                list.push(cx.entity().downgrade());
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            };
            let task = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fixture::fleet(), window, cx);
                    app.real_time = false;
                    app
                })
            });
            (sub, task)
        });
        let (_sub, open_task) = opening;
        let (window, app) = cx
            .foreground_executor()
            .block_test(open_task)
            .expect("open window");

        let focused_input = |window: &Window, cx: &App| {
            tracked_inputs
                .borrow()
                .iter()
                .filter_map(WeakEntity::upgrade)
                .find(|entity| entity.read(cx).focus_handle(cx).is_focused(window))
        };

        // Open Zed example in Details on 9bf75d5, expand compare panel, and focus git-compare-base.
        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_example(window, cx);
                app.select_git(
                    "commit:9bf75d543485f1778362fedf27faf245146da531",
                    true,
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(app.read(cx).git.location.tab, Tab::Details);

            window.click("git-compare-toggle", cx);
            window.render_frame(cx);
        })
        .expect("open compare panel");

        // Next user interaction (separate update so GPUI flushes EntityCreated effects for compare_input).
        cx.update_window(window, |_, window, cx| {
            window.click("git-compare-base", cx);
            window.render_frame(cx);
            assert_eq!(window.find("git-compare-base").focused(), Some(true));

            // Type a draft into the compare input (not composing).
            window.input("d5b", cx);
            window.render_frame(cx);
            let cmp_input = focused_input(window, cx).expect("compare input should be focused");
            assert_eq!(cmp_input.read(cx).value(), "d5b");
            assert!(!cmp_input.read(cx).is_composing());

            // 1st Escape inside non-composing git-compare-base must NOT leave Details:
            // it exits the text input back to Details while preserving the draft.
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(
                app.read(cx).git.location.tab,
                Tab::Details,
                "1st Escape in git-compare-base must keep Tab::Details"
            );
            assert_ne!(
                window.find("git-compare-base").focused(),
                Some(true),
                "1st Escape in git-compare-base should blur the input"
            );
            assert!(
                app.read(cx).inspector.details_focus().is_focused(window),
                "1st Escape in git-compare-base should return focus to Details"
            );
            assert_eq!(cmp_input.read(cx).value(), "d5b");

            // 2nd Escape (now outside Input, focused on Details) transitions Details -> History.
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(
                app.read(cx).git.location.tab,
                Tab::History,
                "2nd Escape after leaving git-compare-base must switch Details -> History"
            );
            assert!(
                app.read(cx).inspector.history_focus().is_focused(window),
                "2nd Escape should focus History"
            );

            // Re-enter Details and test IME composition priority inside git-compare-base.
            app.update(cx, |app, cx| app.git_tab(Tab::Details, window, cx));
            window.render_frame(cx);
            window.click("git-compare-base", cx);
            window.render_frame(cx);
            assert_eq!(window.find("git-compare-base").focused(), Some(true));

            let cmp_input = focused_input(window, cx).expect("compare input should be focused");
            cmp_input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "あ", None, window, cx);
            });
            window.render_frame(cx);
            assert!(
                cmp_input.read(cx).is_composing(),
                "compare input must be composing before 1st Escape"
            );

            // 1st Escape during IME composition cancels/unmarks composition only:
            // compare input keeps focus and Details stays open.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                !cmp_input.read(cx).is_composing(),
                "1st Escape should end IME composition in git-compare-base"
            );
            assert_eq!(
                app.read(cx).git.location.tab,
                Tab::Details,
                "1st Escape during IME composition must keep Tab::Details"
            );
            assert_eq!(
                window.find("git-compare-base").focused(),
                Some(true),
                "1st Escape during IME composition must keep focus in git-compare-base"
            );

            // 2nd Escape (composition finished) exits git-compare-base back to Details.
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(
                app.read(cx).git.location.tab,
                Tab::Details,
                "2nd Escape after IME unmark should exit compare input while staying on Details"
            );
            assert!(
                app.read(cx).inspector.details_focus().is_focused(window),
                "2nd Escape should return focus to Details"
            );

            // 3rd Escape (outside Input) transitions Details -> History.
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(
                app.read(cx).git.location.tab,
                Tab::History,
                "3rd Escape should transition Details -> History"
            );
            assert!(app.read(cx).inspector.history_focus().is_focused(window));
        })
        .expect("verify compare input Escape and IME priority");
    }

    #[gpui_kit::test]
    fn escape_during_search_ime_composition_preserves_search_and_second_escape_dismisses(
        cx: &mut TestAppContext,
    ) {
        use std::cell::RefCell;
        use std::rc::Rc;

        use gpui_kit::component::input::InputState;
        use gpui_kit::{EntityInputHandler as _, Focusable as _, WeakEntity};

        let tracked_inputs: Rc<RefCell<Vec<WeakEntity<InputState>>>> =
            Rc::new(RefCell::new(Vec::new()));
        let tracked_for_obs = Rc::clone(&tracked_inputs);

        let opening = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            let sub = cx.observe_new::<InputState>(move |_, _, cx| {
                let mut list = tracked_for_obs.borrow_mut();
                list.retain(|weak| weak.upgrade().is_some());
                list.push(cx.entity().downgrade());
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(1360.0), px(860.0)),
                ))),
                ..Default::default()
            };
            let task = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    let mut app = FleetApp::new(fixture::fleet(), window, cx);
                    app.real_time = false;
                    app
                })
            });
            (sub, task)
        });
        let (_sub, open_task) = opening;
        let (window, app) = cx
            .foreground_executor()
            .block_test(open_task)
            .expect("open window");

        let focused_input = |window: &Window, cx: &App| {
            tracked_inputs
                .borrow()
                .iter()
                .filter_map(WeakEntity::upgrade)
                .find(|entity| entity.read(cx).focus_handle(cx).is_focused(window))
        };

        cx.update_window(window, |_, window, cx| {
            app.update(cx, |app, cx| {
                app.open_example(window, cx);
                app.select_git(
                    "commit:9bf75d543485f1778362fedf27faf245146da531",
                    true,
                    window,
                    cx,
                );
            });
            window.render_frame(cx);
            assert_eq!(app.read(cx).git.location.tab, Tab::Details);
            assert!(app.read(cx).inspector.details_focus().is_focused(window));

            // 1. Transient Universal Search overlay + IME composition.
            window.press("cmd-k", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.visible());
            assert_eq!(window.find("search-input").focused(), Some(true));

            let search_input = focused_input(window, cx).expect("search input should be focused");
            search_input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "あ", None, window, cx);
            });
            window.render_frame(cx);
            assert!(search_input.read(cx).is_composing());

            // 1st Escape ends IME composition ONLY; Search stays visible and focused.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                !search_input.read(cx).is_composing(),
                "1st Escape must end IME composition in search-input"
            );
            assert!(
                app.read(cx).palette.visible(),
                "1st Escape during IME composition must NOT dismiss transient Search"
            );
            assert!(
                app.read(cx).palette.focused(window, cx),
                "1st Escape during IME composition must keep Search focused"
            );
            assert_eq!(window.find("search-input").focused(), Some(true));
            assert_eq!(app.read(cx).git.location.tab, Tab::Details);

            // 2nd Escape dismisses transient Search and restores focus to initiating Details.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(
                !app.read(cx).palette.visible(),
                "2nd Escape must dismiss transient Search"
            );
            assert_eq!(app.read(cx).git.location.tab, Tab::Details);
            assert!(
                app.read(cx).inspector.details_focus().is_focused(window),
                "2nd Escape must restore focus to initiating Details control"
            );

            // 3rd Escape (now in Details) switches Details -> History.
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).git.location.tab, Tab::History);
            assert!(app.read(cx).inspector.history_focus().is_focused(window));

            // 2. Wide docked Search + IME composition.
            app.update(cx, |app, cx| app.git_tab(Tab::Details, window, cx));
            window.render_frame(cx);
            window.press("cmd-k", cx);
            window.render_frame(cx);
            window.click("search-pin", cx);
            window.render_frame(cx);
            window.click("search-input", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.visible());
            assert!(app.read(cx).palette.pinned());
            assert_eq!(window.find("search-input").focused(), Some(true));

            let docked_input =
                focused_input(window, cx).expect("docked search input should be focused");
            docked_input.update(cx, |state, cx| {
                state.replace_and_mark_text_in_range(None, "漢", None, window, cx);
            });
            window.render_frame(cx);
            assert!(docked_input.read(cx).is_composing());

            // 1st Escape ends IME composition only; docked search-input keeps focus.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!docked_input.read(cx).is_composing());
            assert!(app.read(cx).palette.visible());
            assert!(
                app.read(cx).palette.focused(window, cx),
                "1st Escape during IME in docked Search must keep input focus"
            );

            // 2nd Escape unfocuses docked Search back to Details while keeping dock visible.
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(app.read(cx).palette.visible());
            assert!(!app.read(cx).palette.focused(window, cx));
            assert_eq!(app.read(cx).git.location.tab, Tab::Details);
            assert!(app.read(cx).inspector.details_focus().is_focused(window));

            // 3rd Escape switches Details -> History.
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(app.read(cx).git.location.tab, Tab::History);
        })
        .expect("verify search IME Escape cascade");
    }
}
